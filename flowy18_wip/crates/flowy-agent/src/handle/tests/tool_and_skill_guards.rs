use super::guards::AuthorizedReadAttachments;
use super::{
    AgentWorkspace, append_skill_listing, confined_to, followup_display_text,
    next_stamp, path_guard, prepare_skill_prompt,
    promote_latest_turn_verifications, session_working_directory, shell_guard,
    skill_scope, take_file_change, tool_arg_key, tool_registry,
    tool_result_display_text, upsert_verification_line,
};
use crate::projection::{ChatLine, FileChangeKind, VerificationIssue};
use flowy_agent_core::types::ToolCallArgs;
use flowy_skills::{InstallOrigin, InstalledSkill, parse_skill_id};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn args(name: &str, arguments: serde_json::Value) -> ToolCallArgs {
    ToolCallArgs {
        call_id: "call-1".into(),
        name: name.into(),
        arguments,
    }
}

#[test]
fn staged_office_guard_only_intercepts_shell_changes_to_named_reports() {
    let intents = Arc::new(Mutex::new(Vec::new()));
    let guard = super::guards::staged_office_guard(Arc::clone(&intents));
    let shell =
        |tool: &str, cmd: &str| guard(&args(tool, json!({"command":cmd})));
    let copy = r"$src = 'outputs/本季 Report.docx'; Copy-Item $src -Destination '本季 Report.docx' -Force";
    assert!(shell("powershell", copy).is_none());
    for name in ["outputs/本季 Report.docx", "outputs/notes.md"] {
        intents
            .lock()
            .unwrap()
            .push(("id".into(), name.into(), "hash".into()));
    }
    assert!(shell("powershell", copy).is_some());
    assert!(shell("bash", "cp 'outputs/本季 Report.docx' .").is_some());
    assert!(shell("powershell", "Get-Content '本季 Report.docx'").is_none());
    assert!(shell("bash", "cp '另一份本季 Report.docx' .").is_none());
    assert!(shell("bash", "cp notes.md other.md").is_none());
    assert!(
        guard(&args("create_docx", json!({"path":"other.docx"}))).is_none()
    );
}

#[test]
fn file_tools_stay_inside_the_tool_working_directory() {
    let root = Path::new("/work");
    assert!(confined_to(root, "a/b"));
    assert!(confined_to(root, "./a/../b"));
    assert!(!confined_to(root, "../outside"));
    assert!(!confined_to(root, "/etc/passwd"));
}

fn shell_name() -> &'static str {
    if cfg!(windows) { "powershell" } else { "bash" }
}

#[test]
fn shell_is_not_treated_as_a_file_path() {
    let root = Path::new("/work");
    let active = Arc::new(Mutex::new(HashSet::new()));
    let attachments = AuthorizedReadAttachments::default();
    for name in ["bash", "powershell"] {
        let shell = args(name, json!({ "command": "cd .. && pwd" }));
        assert_eq!(path_guard(root, &[], &active, &attachments, &shell), None);
    }
    let read = args("read_file", json!({ "path": "../outside" }));
    assert!(path_guard(root, &[], &active, &attachments, &read).is_some());
}

#[test]
fn read_file_allows_an_absolute_local_file_outside_the_workspace() {
    let base = std::env::temp_dir().join(format!(
        "flowy-agent-abs-read-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let cwd = base.join("cwd");
    let outside = base.join("desktop");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let file = outside.join("agent build.docx");
    std::fs::write(&file, b"hello").unwrap();
    let active = Arc::new(Mutex::new(HashSet::new()));
    let read = args("read_file", json!({ "path": file.display().to_string() }));
    let no_att = AuthorizedReadAttachments::default();
    assert_eq!(path_guard(&cwd, &[], &active, &no_att, &read), None);
    let write =
        args("write_file", json!({ "path": file.display().to_string() }));
    assert!(path_guard(&cwd, &[], &active, &no_att, &write).is_some());
    *no_att.write_permit.lock().unwrap() = Some(file.display().to_string());
    assert_eq!(path_guard(&cwd, &[], &active, &no_att, &write), None);
    let created = outside.join("new-report.xlsx");
    let create = args(
        "write_file",
        json!({ "path": created.display().to_string() }),
    );
    assert!(path_guard(&cwd, &[], &active, &no_att, &create).is_some());
    *no_att.write_permit.lock().unwrap() = Some(created.display().to_string());
    assert_eq!(path_guard(&cwd, &[], &active, &no_att, &create), None);
    let grep = args(
        "grep",
        json!({
            "path": file.display().to_string(),
            "pattern": "hello"
        }),
    );
    assert!(path_guard(&cwd, &[], &active, &no_att, &grep).is_some());
    let relative = args(
        "read_file",
        json!({ "path": "../desktop/agent build.docx" }),
    );
    assert!(path_guard(&cwd, &[], &active, &no_att, &relative).is_some());
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn production_registry_exposes_file_and_shell_tools_without_todos() {
    let registry =
        tool_registry(Path::new("/work"), Path::new("/work"), &[], Vec::new());
    let names = registry.list();
    assert!(names.iter().any(|name| name == "read_file"));
    for creator in ["create_docx", "create_xlsx", "create_deck"] {
        assert!(!names.iter().any(|name| name == creator));
    }
    for late in [
        "inspect_office",
        "edit_xlsx",
        "excel_preflight",
        "verify_deck",
        "verify_artifact",
        "publish_file",
    ] {
        assert!(!names.iter().any(|name| name == late));
    }
    assert!(names.iter().any(|name| name == shell_name()));
    let other = if cfg!(windows) { "bash" } else { "powershell" };
    assert!(!names.iter().any(|name| name == other));
    assert!(!names.iter().any(|name| name == "todo_write"));
}

fn installed_skill(scripts_enabled: bool) -> InstalledSkill {
    InstalledSkill {
        id: parse_skill_id("owner", "demo", "1.0.0").unwrap(),
        name: "demo".into(),
        description: "Demo <skill> & helpers".into(),
        argument_hint: None,
        user_invocable: true,
        disable_model_invocation: false,
        root: Path::new("/work/skills/demo").to_path_buf(),
        skill_path: Path::new("/work/skills/demo/SKILL.md").to_path_buf(),
        content: "---\nname: demo\n---\nUse the demo.".into(),
        auto_invoke: true,
        scripts_enabled,
        origin: InstallOrigin::Community,
        latest_version: Some("1.0.0".into()),
    }
}

#[test]
fn skill_catalog_shares_bodies_until_replaced() {
    let root = tempfile::tempdir().unwrap();
    let handle = super::AgentHandle::uninitialized(
        root.path().to_path_buf(),
        super::LlmConfig::default(),
    );
    handle.replace_skill_catalog(vec![installed_skill(true)]);
    let first = handle.inner.skill_catalog();
    let second = handle.inner.skill_catalog();
    assert_eq!(first[0].content.as_ptr(), second[0].content.as_ptr());

    handle.replace_skill_catalog(vec![installed_skill(false)]);
    let current = handle.inner.skill_catalog();
    assert!(first[0].scripts_enabled);
    assert!(!current[0].scripts_enabled);
    assert_eq!(handle.skill_catalog()[0], current[0]);
}

#[test]
fn skill_shell_rechecks_revoked_and_removed_roots() {
    let initial: crate::skill_tools::SkillSnapshot =
        vec![installed_skill(true)].into();
    let catalog = Arc::new(Mutex::new(Arc::clone(&initial)));
    let active = Arc::new(Mutex::new(skill_scope(&initial, Vec::new())));
    let check = |command: &str| {
        super::guards::shell_guard_for_turn(
            Path::new("/work"),
            &initial,
            Some(&catalog),
            &active,
            &args(shell_name(), json!({"command": command})),
        )
    };
    let script = "python /work/skills/demo/scripts/quick_validate.py ./draft";
    assert_eq!(check(script), None);
    let mut updated = installed_skill(true);
    updated.latest_version = Some("1.1.0".to_owned());
    *catalog.lock().unwrap() = vec![updated].into();
    assert_eq!(check(script), None);
    let mut changed = installed_skill(true);
    changed.content.push_str("Changed instructions.");
    *catalog.lock().unwrap() = vec![changed].into();
    assert!(check(script).is_some());
    *catalog.lock().unwrap() = vec![installed_skill(false)].into();
    assert!(check(script).is_some());
    *catalog.lock().unwrap() = Arc::default();
    assert!(check(script).is_some());
    assert_eq!(check("echo hi"), None);
}

#[test]
fn disable_model_invocation_excludes_skill_from_auto_scope_but_allows_explicit_slash()
 {
    let mut locked = installed_skill(false);
    locked.auto_invoke = true;
    locked.disable_model_invocation = true;
    let auto_scope = skill_scope(std::slice::from_ref(&locked), Vec::new());
    assert_eq!(
        auto_scope.len(),
        0,
        "disable_model_invocation must block auto scope even when auto_invoke=true"
    );
    let explicit_scope =
        skill_scope(std::slice::from_ref(&locked), vec![locked.id.clone()]);
    assert!(explicit_scope.contains(&locked.id));
    let compiled =
        prepare_skill_prompt("/skill:demo run now", None, &[locked]).unwrap();
    assert!(compiled.prompt.model.contains("Use the demo."));
}

#[test]
fn slash_skill_injects_full_body_and_keeps_display_text() {
    let skill = installed_skill(false);
    let compiled =
        prepare_skill_prompt("/skill:demo summarize this", None, &[skill])
            .unwrap();
    assert!(compiled.prompt.model.contains("<skill name=\"demo\""));
    assert!(compiled.prompt.model.contains("Use the demo."));
    assert_eq!(
        compiled.prompt.display.as_deref(),
        Some("/skill:demo summarize this")
    );
    assert_eq!(compiled.active_skills.len(), 1);
}

fn named_installed_skill(
    owner: &str,
    slug: &str,
    name: &str,
    scripts_enabled: bool,
) -> InstalledSkill {
    InstalledSkill {
        id: parse_skill_id(owner, slug, "1.0.0").unwrap(),
        name: name.into(),
        description: format!("{name} description"),
        argument_hint: None,
        user_invocable: true,
        disable_model_invocation: false,
        root: Path::new(&format!("/work/skills/{owner}/{slug}")).to_path_buf(),
        skill_path: Path::new(&format!("/work/skills/{owner}/{slug}/SKILL.md"))
            .to_path_buf(),
        content: format!("---\nname: {name}\n---\nBody for {slug}."),
        auto_invoke: true,
        scripts_enabled,
        origin: InstallOrigin::Community,
        latest_version: Some("1.0.0".into()),
    }
}

#[test]
fn multi_skill_submission_deduplicates_caps_at_five_and_composes_display() {
    use flowy_agent_core::{
        MAX_SKILL_INVOCATIONS, PromptSubmission, SkillInvocationRef,
    };

    let catalog: Vec<InstalledSkill> = ["s1", "s2", "s3", "s4", "s5", "s6"]
        .into_iter()
        .map(|slug| named_installed_skill("owner", slug, slug, false))
        .collect();

    // Hybrid legacy `/skill:s2` + structured skills with duplicates and 6th distinct skill.
    let submission = PromptSubmission {
        text: "/skill:s2 combine findings".into(),
        display_text: None,
        skills: vec![
            SkillInvocationRef {
                skill_id: "owner/s1".into(),
                display_label: "Skill One".into(),
            },
            SkillInvocationRef {
                skill_id: "s2".into(),
                display_label: "Duplicate Two".into(),
            },
            SkillInvocationRef {
                skill_id: "owner/s3@1.0.0".into(),
                display_label: "s3".into(),
            },
            SkillInvocationRef {
                skill_id: "s4".into(),
                display_label: "s4".into(),
            },
            SkillInvocationRef {
                skill_id: "owner/s5".into(),
                display_label: "s5".into(),
            },
            SkillInvocationRef {
                skill_id: "owner/s6".into(),
                display_label: "s6".into(),
            },
        ],
        references: Vec::new(),
        attachments: Vec::new(),
        quote: None,
    };

    let compiled =
        prepare_skill_prompt(&submission.text, Some(&submission), &catalog)
            .expect("compile multi-skill submission");
    assert_eq!(compiled.active_skills.len(), MAX_SKILL_INVOCATIONS);
    let slugs: Vec<&str> = compiled
        .active_skills
        .iter()
        .map(|id| id.slug.as_str())
        .collect();
    // Order preserved (legacy `s2` first, then `s1`, `s3`, `s4`, `s5`), duplicate `s2` skipped, `s6` capped out.
    assert_eq!(slugs, vec!["s2", "s1", "s3", "s4", "s5"]);
    let inherited_ids: Vec<&str> = compiled
        .inherited_skills
        .iter()
        .map(|skill| skill.skill_id.as_str())
        .collect();
    assert_eq!(
        inherited_ids,
        vec![
            "owner/s2@1.0.0",
            "owner/s1@1.0.0",
            "owner/s3@1.0.0",
            "owner/s4@1.0.0",
            "owner/s5@1.0.0",
        ],
        "inherited_skills must preserve exact owner/slug@version"
    );
    assert!(compiled.prompt.model.contains("Body for s2."));
    assert!(compiled.prompt.model.contains("Body for s1."));
    assert!(compiled.prompt.model.contains("Body for s5."));
    assert!(!compiled.prompt.model.contains("Body for s6."));
    assert!(compiled.prompt.model.ends_with("combine findings"));
    assert_eq!(
        compiled.prompt.display.as_deref(),
        Some("/s2 /Skill One /s3 /s4 /s5 combine findings")
    );

    // Deferred skill-only / attachment-only submissions must read `sub.text`
    // directly without leaking synthesized `receipt.text` into `prompt.model`
    // or duplicating skill badges (`/s1 /s1`).
    let skill_only_sub = PromptSubmission {
        text: String::new(),
        display_text: None,
        skills: vec![SkillInvocationRef {
            skill_id: "owner/s1@1.0.0".into(),
            display_label: "s1".into(),
        }],
        references: Vec::new(),
        attachments: Vec::new(),
        quote: None,
    };
    let compiled_skill_only =
        prepare_skill_prompt("/s1", Some(&skill_only_sub), &catalog)
            .expect("compile deferred skill-only submission");
    assert_eq!(compiled_skill_only.prompt.display.as_deref(), Some("/s1"));
    assert!(
        !compiled_skill_only.prompt.model.ends_with("\n\n/s1"),
        "synthesized receipt.text must not leak into prompt.model: {}",
        compiled_skill_only.prompt.model
    );
    assert_eq!(followup_display_text("", Some(&skill_only_sub)), "/s1");

    let att_only_sub = PromptSubmission {
        text: String::new(),
        display_text: None,
        skills: Vec::new(),
        references: Vec::new(),
        attachments: vec![flowy_agent_core::AttachmentReference {
            path: PathBuf::from("C:/tmp/notes.txt"),
            mime: "text/plain".into(),
            display_name: "notes.txt".into(),
            byte_len: 12,
            staged: false,
        }],
        quote: None,
    };
    let compiled_att_only =
        prepare_skill_prompt("notes.txt", Some(&att_only_sub), &catalog)
            .expect("compile deferred attachment-only submission");
    assert!(
        compiled_att_only.prompt.model.is_empty(),
        "attachment-only deferred submission must not leak filename into model body: {}",
        compiled_att_only.prompt.model
    );
    assert_eq!(
        compiled_att_only.prompt.display.as_deref(),
        Some("[notes.txt]")
    );
    assert_eq!(
        followup_display_text("", Some(&att_only_sub)),
        "[notes.txt]"
    );

    let ref_only_sub = PromptSubmission {
        text: String::new(),
        display_text: None,
        skills: Vec::new(),
        references: vec![flowy_agent_core::ContextReference::ExternalUrl {
            url: "https://example.com/spec".into(),
            display_label: Some("Spec".into()),
        }],
        attachments: Vec::new(),
        quote: None,
    };
    assert_eq!(followup_display_text("", Some(&ref_only_sub)), "@Spec");

    // Explicit display_text is preserved verbatim.
    let explicit_sub = PromptSubmission {
        text: "analyze".into(),
        display_text: Some("/s1 /s2 analyze".into()),
        skills: vec![
            SkillInvocationRef {
                skill_id: "owner/s1".into(),
                display_label: "s1".into(),
            },
            SkillInvocationRef {
                skill_id: "owner/s2".into(),
                display_label: "s2".into(),
            },
        ],
        references: Vec::new(),
        attachments: Vec::new(),
        quote: None,
    };
    let compiled_explicit =
        prepare_skill_prompt(&explicit_sub.text, Some(&explicit_sub), &catalog)
            .expect("explicit display");
    assert_eq!(
        compiled_explicit.prompt.display.as_deref(),
        Some("/s1 /s2 analyze")
    );

    // Unknown and ambiguous skills fail closed.
    let unknown_sub = PromptSubmission {
        text: "hi".into(),
        skills: vec![SkillInvocationRef {
            skill_id: "missing/skill".into(),
            display_label: "missing".into(),
        }],
        ..PromptSubmission::default()
    };
    assert_eq!(
        prepare_skill_prompt("hi", Some(&unknown_sub), &catalog).err(),
        Some("notice.skill_not_found")
    );
    let dup_name_catalog = vec![
        named_installed_skill("alice", "same", "shared", false),
        named_installed_skill("bob", "same", "shared", false),
    ];
    let ambig_sub = PromptSubmission {
        text: "hi".into(),
        skills: vec![SkillInvocationRef {
            skill_id: "shared".into(),
            display_label: "shared".into(),
        }],
        ..PromptSubmission::default()
    };
    assert_eq!(
        prepare_skill_prompt("hi", Some(&ambig_sub), &dup_name_catalog).err(),
        Some("notice.skill_ambiguous")
    );
}

#[cfg(windows)]
fn create_test_dir_link(link: &Path, target: &Path) {
    let status = std::process::Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &link.to_string_lossy(),
            &target.to_string_lossy(),
        ])
        .status()
        .expect("invoke cmd mklink /J");
    assert!(status.success(), "mklink /J failed");
}

#[cfg(unix)]
fn create_test_dir_link(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).expect("create dir symlink");
}

#[test]
fn authorized_attachments_allow_exact_readonly_files_and_reject_escapes() {
    use flowy_agent_core::{
        AttachmentReference, ContextReference, PromptSubmission,
    };

    let base = std::env::temp_dir().join(format!(
        "flowy-att-guard-{}-{}",
        std::process::id(),
        next_stamp()
    ));
    let data_root = base.join("data");
    let staged_dir = data_root.join("composer_staged");
    let cwd = base.join("workspace");
    let external_dir = base.join("external");
    let secret_dir = base.join("secrets");
    std::fs::create_dir_all(&staged_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&external_dir).unwrap();
    std::fs::create_dir_all(&secret_dir).unwrap();

    let allowed_file = external_dir.join("brief.txt");
    let unauthorized_sibling = external_dir.join("sibling.txt");
    let secret_file = secret_dir.join("key.txt");
    let staged_paste = staged_dir.join("paste-001.txt");
    std::fs::write(&allowed_file, "allowed external brief").unwrap();
    std::fs::write(&unauthorized_sibling, "unauthorized sibling").unwrap();
    std::fs::write(&secret_file, "top secret key").unwrap();
    std::fs::write(&staged_paste, "long pasted snippet").unwrap();
    let unwhitelisted_staged = staged_dir.join("other-session.txt");
    std::fs::write(&unwhitelisted_staged, "private staged snippet").unwrap();

    // Create a junction/symlink escaping from external_dir -> secret_dir
    // and another inside composer_staged -> secret_dir.
    let ext_escape_link = external_dir.join("escape_junc");
    let staged_escape_link = staged_dir.join("staged_escape");
    create_test_dir_link(&ext_escape_link, &secret_dir);
    create_test_dir_link(&staged_escape_link, &secret_dir);

    let submission = PromptSubmission {
        text: "inspect files".into(),
        attachments: vec![
            AttachmentReference {
                path: allowed_file.clone(),
                mime: "text/plain".into(),
                display_name: "brief.txt".into(),
                byte_len: 22,
                staged: false,
            },
            // Hostile staged attachment escaping composer_staged via junction: MUST NOT enter whitelist!
            AttachmentReference {
                path: staged_escape_link.join("key.txt"),
                mime: "text/plain".into(),
                display_name: "key.txt".into(),
                byte_len: 14,
                staged: true,
            },
        ],
        references: vec![ContextReference::PastedSnippet {
            staging_id: "paste-001".into(),
            staged_path: Some(staged_paste.clone()),
            byte_len: 19,
            line_count: 1,
            preview: Some("long pasted".into()),
        }],
        ..PromptSubmission::default()
    };

    let whitelist = AuthorizedReadAttachments::from_submission(
        &data_root,
        "sess-test",
        Some(&submission),
    );
    let active = Arc::new(Mutex::new(HashSet::new()));

    // Positive: exact authorized external file + staged paste allowed for read_file & grep.
    for tool in ["read_file", "grep"] {
        let allow_ext =
            args(tool, json!({ "path": allowed_file.display().to_string() }));
        assert_eq!(
            path_guard(&cwd, &[], &active, &whitelist, &allow_ext),
            None,
            "{tool} must allow explicitly authorized external file"
        );
        let allow_staged =
            args(tool, json!({ "path": staged_paste.display().to_string() }));
        assert_eq!(
            path_guard(&cwd, &[], &active, &whitelist, &allow_staged),
            None,
            "{tool} must allow explicitly authorized composer_staged file"
        );
    }

    // Hostile: write/edit/glob on authorized file or parent dir MUST be rejected.
    for tool in [
        "write_file",
        "edit_file",
        "create_deck",
        "create_docx",
        "create_xlsx",
        "glob",
    ] {
        let target = if tool == "glob" {
            external_dir.display().to_string()
        } else {
            allowed_file.display().to_string()
        };
        let denied = args(tool, json!({ "path": target }));
        assert!(
            path_guard(&cwd, &[], &active, &whitelist, &denied).is_some(),
            "{tool} must be denied on outside-workspace attachments"
        );
    }

    // Hostile: unauthorized sibling, secret file, and ancestor junction escape
    // stay rejected for grep (while read_file preserves #598 host-file access
    // outside composer_staged).
    for outside_path in [
        unauthorized_sibling.display().to_string(),
        secret_file.display().to_string(),
        ext_escape_link.join("key.txt").display().to_string(),
    ] {
        let grep_denied =
            args("grep", json!({ "path": outside_path, "pattern": "secret" }));
        assert!(
            path_guard(&cwd, &[], &active, &whitelist, &grep_denied).is_some(),
            "grep must fail-closed on unauthorized outside path: {outside_path}"
        );
    }

    // Hostile: unwhitelisted composer_staged file, staged junction escape,
    // leaf junction, UNC/device prefixes (rejected on all platforms), traversal.
    for hostile_path in [
        unwhitelisted_staged.display().to_string(),
        staged_escape_link.join("key.txt").display().to_string(),
        ext_escape_link.display().to_string(),
        r"\\attacker\share\brief.txt".to_owned(),
        r"\\.\NUL".to_owned(),
        r"\\?\UNC\attacker\share\brief.txt".to_owned(),
        r"\??\C:\Windows\win.ini".to_owned(),
        "//attacker/share/brief.txt".to_owned(),
        "../secrets/key.txt".to_owned(),
    ] {
        let read_hostile = args("read_file", json!({ "path": hostile_path }));
        assert!(
            path_guard(&cwd, &[], &active, &whitelist, &read_hostile).is_some(),
            "must fail-closed on unauthorized staged or escaped path: {hostile_path}"
        );
    }
    #[cfg(unix)]
    {
        let unix_dev_null = args("read_file", json!({ "path": "/dev/null" }));
        assert!(
            path_guard(&cwd, &[], &active, &whitelist, &unix_dev_null)
                .is_some(),
            "must reject Unix device special file /dev/null"
        );
    }

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn cross_session_managed_attachments_are_rejected_for_staged_and_external_submissions()
 {
    use crate::handle::append_submission_context_to_prompt;
    use flowy_agent_core::{
        AttachmentReference, ContextReference, PromptSubmission, PromptTurn,
    };

    let base = std::env::temp_dir().join(format!(
        "flowy-cross-session-att-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let data_root = base.join("data");
    let staged_dir = data_root.join("composer_staged");
    let sess_a_dir = data_root.join("session_attachments").join("sess-A");
    let sess_b_dir = data_root.join("session_attachments").join("sess-B");
    let cwd = base.join("workspace");
    std::fs::create_dir_all(&staged_dir).unwrap();
    std::fs::create_dir_all(&sess_a_dir).unwrap();
    std::fs::create_dir_all(&sess_b_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();

    let sess_a_secret = sess_a_dir.join("a_secret.txt");
    let sess_b_owned = sess_b_dir.join("b_owned.txt");
    let draft_file = staged_dir.join("draft.txt");
    std::fs::write(&sess_a_secret, "SESSION_A_SECRET").unwrap();
    std::fs::write(&sess_b_owned, "SESSION_B_OWNED").unwrap();
    std::fs::write(&draft_file, "COMPOSER_DRAFT").unwrap();

    let active = Arc::new(Mutex::new(HashSet::new()));
    let hostile_sub = PromptSubmission {
        text: "inspect".into(),
        references: vec![ContextReference::PastedSnippet {
            staging_id: "cross-paste".into(),
            staged_path: Some(sess_a_secret.clone()),
            byte_len: 16,
            line_count: 1,
            preview: None,
        }],
        attachments: vec![
            AttachmentReference {
                path: sess_a_secret.clone(),
                mime: "text/plain".into(),
                display_name: "a_secret_staged.txt".into(),
                byte_len: 16,
                staged: true,
            },
            AttachmentReference {
                path: sess_a_secret.clone(),
                mime: "text/plain".into(),
                display_name: "a_secret_ext.txt".into(),
                byte_len: 16,
                staged: false,
            },
            AttachmentReference {
                path: draft_file.clone(),
                mime: "text/plain".into(),
                display_name: "draft_ext.txt".into(),
                byte_len: 14,
                staged: false,
            },
            AttachmentReference {
                path: sess_b_owned.clone(),
                mime: "text/plain".into(),
                display_name: "b_owned_ext.txt".into(),
                byte_len: 15,
                staged: false,
            },
            AttachmentReference {
                path: sess_b_owned.clone(),
                mime: "text/plain".into(),
                display_name: "b_owned_staged.txt".into(),
                byte_len: 15,
                staged: true,
            },
        ],
        ..PromptSubmission::default()
    };

    let whitelist = AuthorizedReadAttachments::from_submission(
        &data_root,
        "sess-B",
        Some(&hostile_sub),
    );
    for tool in ["read_file", "grep"] {
        let deny_other =
            args(tool, json!({ "path": sess_a_secret.display().to_string() }));
        assert!(
            path_guard(&cwd, &[], &active, &whitelist, &deny_other).is_some(),
            "{tool} must reject sess-A attachment on sess-B (staged or staged=false)"
        );
        let deny_draft_as_ext =
            args(tool, json!({ "path": draft_file.display().to_string() }));
        assert!(
            path_guard(&cwd, &[], &active, &whitelist, &deny_draft_as_ext)
                .is_some(),
            "{tool} must reject composer_staged passed with staged=false"
        );
        let allow_owned =
            args(tool, json!({ "path": sess_b_owned.display().to_string() }));
        assert_eq!(
            path_guard(&cwd, &[], &active, &whitelist, &allow_owned),
            None,
            "{tool} must allow sess-B's own staged=true session_attachment"
        );
    }

    let mut prompt = PromptTurn::plain("inspect");
    assert_eq!(
        append_submission_context_to_prompt(
            &mut prompt,
            &data_root,
            "sess-B",
            &hostile_sub,
            &HashMap::new(),
        ),
        Ok(())
    );
    assert!(
        !prompt.model.contains("a_secret.txt")
            && !prompt.model.contains("a_secret_staged.txt")
            && !prompt.model.contains("a_secret_ext.txt")
            && !prompt.model.contains("draft_ext.txt")
            && !prompt.model.contains("b_owned_ext.txt"),
        "SubmissionContext must exclude cross-session and non-staged managed files: {}",
        prompt.model
    );
    assert!(
        prompt.model.contains("b_owned_staged.txt"),
        "SubmissionContext must retain sess-B's own staged attachment: {}",
        prompt.model
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn submission_context_resolves_explicit_knowledge_only_and_fails_closed_when_deleted()
 {
    use crate::handle::append_submission_context_to_prompt;
    use flowy_agent_core::{ContextReference, PromptSubmission, PromptTurn};
    let mut bodies = HashMap::new();
    bodies.insert(
        "local-abc".to_owned(),
        "Full company tone guidelines: keep sentences crisp.".to_owned(),
    );
    bodies.insert(
        "local-peer-same-name".to_owned(),
        "Different entry sharing the same name.".to_owned(),
    );
    let root = std::env::temp_dir();

    // 1. Non-empty knowledge catalog MUST inject 0 bytes when unreferenced.
    let plain_sub = PromptSubmission {
        text: "Hello world".into(),
        ..PromptSubmission::default()
    };
    let mut plain_prompt = PromptTurn::plain("Hello world");
    assert_eq!(
        append_submission_context_to_prompt(
            &mut plain_prompt,
            &root,
            "sess-1",
            &plain_sub,
            &bodies,
        ),
        Ok(())
    );
    assert_eq!(plain_prompt.model, "Hello world");

    // 2. Explicitly `@`-mentioned KnowledgeEntry resolves full body on demand.
    let ref_sub = PromptSubmission {
        text: "Draft intro using @Tone".into(),
        references: vec![ContextReference::KnowledgeEntry {
            entry_id: "local-abc".into(),
            source_kind: Some("profile_local".into()),
            name: Some("Tone".into()),
            usage: Some("Copywriting".into()),
            excerpt: Some("Short excerpt".into()),
        }],
        ..PromptSubmission::default()
    };
    let mut ref_prompt = PromptTurn::plain("Draft intro using @Tone");
    assert_eq!(
        append_submission_context_to_prompt(
            &mut ref_prompt,
            &root,
            "sess-1",
            &ref_sub,
            &bodies,
        ),
        Ok(())
    );
    assert!(ref_prompt.model.contains("knowledge_entry: id=local-abc"));
    assert!(
        ref_prompt
            .model
            .contains("Full company tone guidelines: keep sentences crisp.")
    );

    // 3. Deleted entry from live map must fail closed without falling back to
    //    stale excerpt OR a same-name peer entry.
    let mut only_peer = HashMap::new();
    only_peer.insert(
        "local-peer-same-name".to_owned(),
        "Different entry sharing the same name.".to_owned(),
    );
    let mut fallback_prompt = PromptTurn::plain("Draft intro using @Tone");
    assert_eq!(
        append_submission_context_to_prompt(
            &mut fallback_prompt,
            &root,
            "sess-1",
            &ref_sub,
            &only_peer,
        ),
        Err("notice.knowledge_not_found")
    );
    assert!(
        !fallback_prompt.model.contains("Short excerpt"),
        "deleted knowledge entry must not inject stale excerpt: {}",
        fallback_prompt.model
    );
    assert!(
        !fallback_prompt.model.contains("Different entry sharing"),
        "deleted knowledge entry must not fall back to same-name peer: {}",
        fallback_prompt.model
    );
}

#[test]
fn available_skill_listing_is_xml_escaped() {
    let listing = append_skill_listing("base", &[installed_skill(false)]);
    assert!(listing.starts_with("base\n\n"));
    assert!(listing.contains("<available_skills>"));
    assert!(listing.contains("Demo &lt;skill&gt; &amp; helpers"));
    assert!(listing.contains("/work/skills/demo/SKILL.md"));
}

#[test]
fn shell_allows_workspace_commands_even_when_skill_scripts_are_disabled() {
    let cwd = Path::new("/work");
    let skill = installed_skill(false);
    let active = Arc::new(Mutex::new(HashSet::from([skill.id.clone()])));
    let shell = args(shell_name(), json!({ "command": "echo hi" }));
    assert!(
        shell_guard(cwd, std::slice::from_ref(&skill), &active, &shell)
            .is_none()
    );

    let workspace_glob = args(shell_name(), json!({ "command": "ls *.txt" }));
    assert!(
        shell_guard(
            cwd,
            std::slice::from_ref(&skill),
            &active,
            &workspace_glob
        )
        .is_none()
    );
}

#[test]
fn skill_scripts_require_active_skill_and_scripts_enabled() {
    let cwd = Path::new("/work");
    let skill = installed_skill(false);
    let active = Arc::new(Mutex::new(HashSet::from([skill.id.clone()])));
    let run_script = args(
        shell_name(),
        json!({
            "command": "python /work/skills/demo/scripts/quick_validate.py ./draft"
        }),
    );
    let blocked =
        shell_guard(cwd, std::slice::from_ref(&skill), &active, &run_script);
    assert!(
        blocked
            .as_deref()
            .is_some_and(|msg| msg.contains("does not have script permission")),
        "expected script permission denial, got {blocked:?}"
    );

    let mut enabled = skill;
    enabled.scripts_enabled = true;
    assert!(
        shell_guard(cwd, std::slice::from_ref(&enabled), &active, &run_script)
            .is_none()
    );

    let empty_active = Arc::new(Mutex::new(HashSet::new()));
    assert!(
        shell_guard(cwd, &[enabled], &empty_active, &run_script).is_some(),
        "inactive skill script must be blocked even when scripts_enabled is true"
    );
}

#[test]
fn skill_paths_outside_scripts_and_traversal_are_always_blocked() {
    let cwd = Path::new("/work/project");
    let mut skill = installed_skill(true);
    skill.root = Path::new("/work/skills/demo").to_path_buf();
    skill.skill_path = skill.root.join("SKILL.md");
    let active = Arc::new(Mutex::new(HashSet::from([skill.id.clone()])));

    for command in [
        "cat /work/skills/demo/SKILL.md",
        "python /work/skills/demo/helper.py",
        "python /work/skills/demo/scripts/../SKILL.md",
        "python ../skills/demo/SKILL.md",
        "cd /work/skills/demo/scripts",
        "python --script=/work/skills/demo/SKILL.md",
        "python \"/work/skills/demo/scripts/*.py\"",
        "python /work/skills/demo/scripts/$TARGET",
        "bash -c \"cat /work/skills/demo/SKILL.md\"",
    ] {
        let call = args(shell_name(), json!({ "command": command }));
        assert!(
            shell_guard(cwd, std::slice::from_ref(&skill), &active, &call)
                .is_some(),
            "expected command touching outside scripts/ or unresolvable path to be blocked: {command}"
        );
    }

    let relative_ok = args(
        shell_name(),
        json!({
            "command": "python ../skills/demo/scripts/quick_validate.py ./target"
        }),
    );
    assert!(
        shell_guard(cwd, std::slice::from_ref(&skill), &active, &relative_ok)
            .is_none()
    );

    let key_value_ok = args(
        shell_name(),
        json!({
            "command": "python --script=\"/work/skills/demo/scripts/quick_validate.py\""
        }),
    );
    assert!(shell_guard(cwd, &[skill], &active, &key_value_ok).is_none());
}

#[test]
fn shell_guard_blocks_skill_paths_hidden_by_quotes_directories_and_expansion() {
    let cwd = Path::new("/work/project");
    let mut skill = installed_skill(true);
    skill.root = Path::new("/work/skills/demo").to_path_buf();
    skill.skill_path = skill.root.join("SKILL.md");
    let active = Arc::new(Mutex::new(HashSet::from([skill.id.clone()])));

    // Quote removal used to authorize the script path and skip the command
    // that the same quoted word still contains.
    let quoted_compound = if cfg!(windows) {
        "python \"/work/skills/demo/scripts/quick_validate.py; Get-Content /work/skills/demo/SKILL.md\""
    } else {
        "python \"/work/skills/demo/scripts/quick_validate.py; cat /work/skills/demo/SKILL.md\""
    };
    // A directory the command creates inside scripts/ is not the workspace
    // the guard started in. Parent-relative paths after the change must be
    // judged from there, where `../..` reaches SKILL.md.
    let changed_directory = if cfg!(windows) {
        "New-Item -ItemType Directory /work/skills/demo/scripts/nested | Out-Null; Set-Location /work/skills/demo/scripts/nested; Get-Content ..\\..\\SKILL.md"
    } else {
        "mkdir -p /work/skills/demo/scripts/nested && cd /work/skills/demo/scripts/nested && cat ../../SKILL.md"
    };
    // Another quote layer used to fall through once the nesting bound was hit.
    let deeply_nested = "bash -c \"bash -c \\\"bash -c \\\\\\\"cat /work/skills/demo/SKILL.md\\\\\\\"\\\"\"";
    let path_option = if cfg!(windows) {
        "Set-Location -Path /work/skills/demo/scripts/nested; Get-Content ..\\..\\SKILL.md"
    } else {
        "cd -P /work/skills/demo/scripts/nested && cat ../../SKILL.md"
    };
    let mut blocked = vec![
        quoted_compound,
        changed_directory,
        path_option,
        "python ~/skills/demo/SKILL.md",
        "python ~/.flowy/skills/installed/demo/SKILL.md",
        "python $HOME/skills/demo/SKILL.md",
        deeply_nested,
    ];
    if cfg!(windows) {
        blocked.push("Get-Content C:SKILL.md");
        blocked.push("Get-Content C:..\\skills\\demo\\SKILL.md");
        blocked.push("Get-Content $env:USERPROFILE\\skills\\demo\\SKILL.md");
    }

    for command in blocked {
        let call = args(shell_name(), json!({ "command": command }));
        assert!(
            shell_guard(cwd, std::slice::from_ref(&skill), &active, &call)
                .is_some(),
            "expected hidden skill path to be blocked: {command}"
        );
    }

    // The same directory change still allows the script that lives in scripts/.
    let script_after_cd = if cfg!(windows) {
        "New-Item -ItemType Directory /work/skills/demo/scripts/nested | Out-Null; Set-Location /work/skills/demo/scripts/nested; python ..\\quick_validate.py"
    } else {
        "mkdir -p /work/skills/demo/scripts/nested && cd /work/skills/demo/scripts/nested && python ../quick_validate.py"
    };
    let allowed = args(shell_name(), json!({ "command": script_after_cd }));
    assert!(
        shell_guard(cwd, std::slice::from_ref(&skill), &active, &allowed)
            .is_none(),
        "a script inside scripts/ stays allowed after changing into that directory"
    );

    // Home expansion is refused whenever a skill is installed, because the
    // profile is where those skills are stored. With no skill in scope the
    // guard has nothing to protect and stays out of the way.
    let home = args(shell_name(), json!({ "command": "cat ~/notes.txt" }));
    assert!(shell_guard(cwd, &[], &active, &home).is_none());
    assert!(
        shell_guard(cwd, std::slice::from_ref(&skill), &active, &home)
            .is_some()
    );

    // From the skill root, `popd` returns to that root, and a word named `sl`
    // is an argument rather than Set-Location. Both must still see SKILL.md.
    let skill_cwd = Path::new("/work/skills/demo");
    let pop_back = if cfg!(windows) {
        "pushd /work/skills/demo/scripts/nested; popd; Get-Content .\\SKILL.md"
    } else {
        "pushd /work/skills/demo/scripts/nested; popd; cat ./SKILL.md"
    };
    let argument_named_cd = if cfg!(windows) {
        "python sl C:\\work\\project; Get-Content .\\SKILL.md"
    } else {
        "python sl /work/project; cat ./SKILL.md"
    };
    for command in [pop_back, argument_named_cd] {
        let call = args(shell_name(), json!({ "command": command }));
        assert!(
            shell_guard(
                skill_cwd,
                std::slice::from_ref(&skill),
                &active,
                &call
            )
            .is_some(),
            "expected skill root file to stay blocked: {command}"
        );
    }
}

#[test]
fn skill_shell_guard_handles_spaces_and_real_paths() {
    let base = std::env::temp_dir().join(format!(
        "flowy-agent-skill-shell-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let cwd = base.join("workspace");
    let skill_root = base.join("my skills").join("demo");
    let scripts_dir = skill_root.join("scripts");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&scripts_dir).unwrap();
    let script_path = scripts_dir.join("quick_validate.py");
    std::fs::write(&script_path, "print('ok')\n").unwrap();
    std::fs::write(skill_root.join("SKILL.md"), "---\nname: demo\n---\n")
        .unwrap();

    let mut skill = installed_skill(true);
    skill.root = skill_root.clone();
    skill.skill_path = skill_root.join("SKILL.md");
    let active = Arc::new(Mutex::new(HashSet::from([skill.id.clone()])));

    let quoted_ok = args(
        shell_name(),
        json!({ "command": format!("python \"{}\"", script_path.display()) }),
    );
    assert!(
        shell_guard(&cwd, std::slice::from_ref(&skill), &active, &quoted_ok)
            .is_none()
    );

    #[cfg(windows)]
    {
        let upper_slash = script_path
            .display()
            .to_string()
            .replace('\\', "/")
            .to_uppercase();
        let case_ok = args(
            shell_name(),
            json!({ "command": format!("python \"{upper_slash}\"") }),
        );
        assert!(
            shell_guard(&cwd, std::slice::from_ref(&skill), &active, &case_ok)
                .is_none()
        );
    }

    let skill_md_blocked = args(
        shell_name(),
        json!({
            "command": format!("cat \"{}\"", skill.skill_path.display())
        }),
    );
    assert!(shell_guard(&cwd, &[skill], &active, &skill_md_blocked).is_some());

    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn auto_listed_skills_are_in_shell_scope() {
    let cwd = Path::new("/work");
    let skill = installed_skill(false);
    let active = Arc::new(Mutex::new(skill_scope(
        std::slice::from_ref(&skill),
        Vec::new(),
    )));
    assert!(active.lock().unwrap().contains(&skill.id));

    let workspace_cmd = args(shell_name(), json!({ "command": "echo hi" }));
    assert!(
        shell_guard(cwd, std::slice::from_ref(&skill), &active, &workspace_cmd)
            .is_none()
    );

    let skill_script = args(
        shell_name(),
        json!({
            "command": "python /work/skills/demo/scripts/quick_validate.py"
        }),
    );
    assert!(shell_guard(cwd, &[skill], &active, &skill_script).is_some());
}

#[test]
fn reading_or_grepping_a_skill_marks_it_active_and_allows_its_root() {
    let base = std::env::temp_dir().join(format!(
        "flowy-agent-skill-guard-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let cwd = base.join("cwd");
    let skill_root = base.join("skill");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&skill_root).unwrap();
    std::fs::write(skill_root.join("SKILL.md"), "body").unwrap();
    let mut skill = installed_skill(false);
    skill.root = skill_root.clone();
    skill.skill_path = skill_root.join("SKILL.md");
    let active = Arc::new(Mutex::new(HashSet::new()));
    let attachments = AuthorizedReadAttachments::default();
    let read = args(
        "read_file",
        json!({ "path": skill.skill_path.display().to_string() }),
    );
    assert_eq!(
        path_guard(&cwd, &[skill.clone()], &active, &attachments, &read),
        None
    );
    assert!(active.lock().unwrap().contains(&skill.id));

    let grep_active = Arc::new(Mutex::new(HashSet::new()));
    let grep = args(
        "grep",
        json!({
            "path": skill_root.display().to_string(),
            "pattern": "body"
        }),
    );
    assert_eq!(
        path_guard(&cwd, &[skill.clone()], &grep_active, &attachments, &grep),
        None
    );
    assert!(grep_active.lock().unwrap().contains(&skill.id));
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn session_workspace_overrides_default_tool_directory() {
    let root = Path::new("/flowy-data");
    let workspace = AgentWorkspace {
        project_id: "project-a".into(),
        root: Path::new("/work/project-a").to_path_buf(),
    };
    assert_eq!(
        session_working_directory(root, Some(&workspace)),
        workspace.root,
    );
    assert_eq!(
        session_working_directory(root, None),
        root.join("sessions").join("cwd"),
    );
}

#[test]
fn publish_tool_result_uses_ui_key_without_changing_other_tools() {
    let payload = r#"{"status":"staged","message":"File staged.","ui_key":"chat.publish.staged"}"#;
    assert_eq!(
        tool_result_display_text("publish_file", payload),
        "chat.publish.staged"
    );
    assert_eq!(tool_result_display_text("write_file", payload), payload);
}

#[test]
fn file_change_counts_changed_lines_for_edits() {
    let args = Mutex::new(HashMap::new());
    args.lock().expect("lock").insert(
        tool_arg_key("s", "c1"),
        json!({
            "path": "src/a.rs",
            "old_string": "a\nb\nc",
            "new_string": "a\nB\nc",
        }),
    );
    let edit = take_file_change(&args, "s", "c1", Path::new("/work"))
        .expect("edit change");
    assert!(edit.path.ends_with("a.rs"), "path={}", edit.path);
    assert_eq!(edit.kind, FileChangeKind::Update);
    assert_eq!((edit.added, edit.removed), (1, 1));
    assert!(!edit.binary);
    // The cached arguments are dropped once the row is built.
    assert!(take_file_change(&args, "s", "c1", Path::new("/work")).is_none());
}

#[test]
fn file_change_reports_only_additions_for_whole_file_writes() {
    let args = Mutex::new(HashMap::new());
    args.lock().expect("lock").insert(
        tool_arg_key("s", "c2"),
        json!({ "path": "new.md", "content": "one\ntwo\n" }),
    );
    let write = take_file_change(&args, "s", "c2", Path::new("/work"))
        .expect("write change");
    assert_eq!(write.kind, FileChangeKind::Add);
    assert_eq!((write.added, write.removed), (2, 0));
}

#[test]
fn relative_tool_paths_resolve_against_the_session_directory() {
    let args = Mutex::new(HashMap::new());
    args.lock().expect("lock").insert(
        tool_arg_key("s", "c3"),
        json!({ "path": "notes/a.md", "content": "x\n" }),
    );
    let change =
        take_file_change(&args, "s", "c3", Path::new("/work")).expect("change");
    assert!(change.path.contains("notes"), "path={}", change.path);
    assert!(change.path.ends_with("a.md"));
}

#[test]
fn blank_tool_paths_produce_no_row() {
    let args = Mutex::new(HashMap::new());
    args.lock().expect("lock").insert(
        tool_arg_key("s", "c4"),
        json!({ "path": "   ", "content": "x" }),
    );
    assert!(take_file_change(&args, "s", "c4", Path::new("/work")).is_none());
}

#[test]
fn deck_tools_cannot_escape_the_working_directory() {
    let root = Path::new("/work");
    let active = Arc::new(Mutex::new(HashSet::new()));
    let attachments = AuthorizedReadAttachments::default();
    for tool in [
        "create_deck",
        "create_docx",
        "create_xlsx",
        "verify_deck",
        "verify_artifact",
    ] {
        let escaped = args(tool, json!({ "path": "../outside.pptx" }));
        assert!(
            path_guard(root, &[], &active, &attachments, &escaped).is_some(),
            "{tool} must reject parent traversal"
        );
        let inside = args(tool, json!({ "path": "outputs/sub/deck.pptx" }));
        assert_eq!(path_guard(root, &[], &active, &attachments, &inside), None);
    }
}

#[test]
fn verification_cards_supersede_older_failures_and_pin_above_artifacts() {
    let mut lines = vec![
        ChatLine::User {
            text: "Build Q3 deck".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::Verification {
            report_id: "report-fail".into(),
            artifact_path: "outputs/sub/q3-east.pptx".into(),
            artifact_hash: "aaaa1111".into(),
            ok: false,
            issues: vec![VerificationIssue {
                code: "ANCHOR_MISSING".into(),
                field: "S0-title".into(),
            }],
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
    ];
    upsert_verification_line(
        &mut lines,
        ChatLine::Verification {
            report_id: "report-pass".into(),
            artifact_path: "outputs\\sub\\q3-east.pptx".into(),
            artifact_hash: "bbbb2222".into(),
            ok: true,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
    );
    lines.push(ChatLine::Assistant {
        text: "Summary table".into(),
        message_id: None,
    });
    lines.push(ChatLine::Artifact {
        artifact_id: "art-1".into(),
    });

    promote_latest_turn_verifications(&mut lines);

    let verification_count = lines
        .iter()
        .filter(|line| matches!(line, ChatLine::Verification { .. }))
        .count();
    assert_eq!(
        verification_count, 1,
        "older failed verification must be superseded by the latest pass"
    );
    assert!(matches!(lines[1], ChatLine::Assistant { .. }));
    assert!(matches!(
        &lines[2],
        ChatLine::Verification {
            report_id,
            ok: true,
            ..
        } if report_id == "report-pass"
    ));
    assert!(matches!(
        &lines[3],
        ChatLine::Artifact { artifact_id } if artifact_id == "art-1"
    ));
}

#[test]
fn w29a_skill_guard_allows_powershell_colon_expressions_and_blocks_real_ads() {
    let cwd = Path::new("/work/project");
    let mut skill = installed_skill(true);
    skill.root = Path::new("/work/skills/demo").to_path_buf();
    skill.skill_path = skill.root.join("SKILL.md");
    let active = Arc::new(Mutex::new(HashSet::from([skill.id.clone()])));

    #[expect(
        clippy::literal_string_with_formatting_args,
        reason = "PowerShell -f format literals intentionally contain {0}/{3:P2}/{1:N2} placeholders"
    )]
    let allowed_cmds = [
        r#"Get-Date -Format "yyyy-MM-dd HH:mm:ss""#,
        r"[math]::Round(1.23, 2)",
        r#"Write-Output ("{0}\t{3:P2}" -f "Beijing", 0.25)"#,
        "Write-Output (\"{0}\t{3:P2}\" -f \"Beijing\", 0.25)",
        r#"Write-Output ("{0}: {1:N2}" -f "Total", [math]::Round(12.345, 2))"#,
        r"Get-ChildItem -ErrorAction:SilentlyContinue",
        r"Get-ChildItem -Recurse:$true -Force:$false",
        r"Get-Content alpha.csv -Raw:$true",
    ];
    for command in allowed_cmds {
        let call = args("powershell", json!({ "command": command }));
        assert_eq!(
            shell_guard(cwd, std::slice::from_ref(&skill), &active, &call),
            None,
            "legitimate PowerShell colon expression must not be falsely denied: {command}"
        );
    }

    #[expect(
        clippy::literal_string_with_formatting_args,
        reason = "adversarial PowerShell ADS test literals intentionally contain {0} format syntax"
    )]
    let blocked_cmds = [
        r"Get-Content secret.txt:ads",
        r"Get-Content secret.txt::$DATA",
        r"Get-Content foo/bar:baz",
        r"Get-Content C:..\skills\a.py",
        r"Get-Content \\evil\share\x",
        r"Get-Content \\?\C:\Windows\win.ini",
        r"Get-Content CON",
        r"Get-Content NUL",
        r"Get-Content COM1",
        r"Get-Content LPT1",
        r"Get-Content ~/skills/demo/SKILL.md",
        r#"[System.IO.File]::ReadAllText("/work/skills/demo/SKILL.md")"#,
        // L2 adversarial bypass vectors: non-allowlisted switch colons &
        // composite-format ADS smuggling.
        r"cd /work/skills; Set-Location -Path:demo; Get-Content SKILL.md",
        r"Set-Location -LiteralPath:demo",
        r"Get-Content -foo:ads",
        r"Get-Content 'foo{0}:ads'",
        r"Get-Content 'secret{0::$DATA}'",
        r"Get-Content 'dir\temp{0}:ads'",
        r"Get-Content 'dir\notes{0::$DATA}'",
        r"Get-Content 'foo{0:N2}'",
        r"Get-Content '{0}:stream'",
    ];
    for command in blocked_cmds {
        let call = args("powershell", json!({ "command": command }));
        assert!(
            shell_guard(cwd, std::slice::from_ref(&skill), &active, &call)
                .is_some(),
            "hostile PowerShell path/ADS/device/skill escape must stay fail-closed: {command}"
        );
    }
}
