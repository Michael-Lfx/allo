use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use flowy_agent::ContextReference;
use flowy_studio_ports::SkillChip;

use crate::completion::trigger_machine::TriggerKind;
use crate::context_chips::ContextChipKind;

use super::{
    ConversationThreadMentionSource, DeliverableArtifactMentionSource,
    DeliverableMentionSeed, KnowledgeMentionSeed, KnowledgeMentionSource,
    MentionCandidate, MentionCategory, MentionFilterTab, MentionSearchMachine,
    MentionSource as _, ThreadMentionSeed, WorkspaceFileMentionSource,
    drillable_directory_text, search_slash_candidates,
};

fn make_temp_dir(tag: &str) -> PathBuf {
    let dir =
        crate::test_support::temp_test_path(&format!("mention-test-{tag}"));
    fs::create_dir_all(&dir).expect("create temp workspace");
    dir
}

#[test]
fn searches_all_three_sources_and_keeps_deliverables_and_threads_on_unbound_home()
 {
    let root = make_temp_dir("three-sources");
    fs::create_dir_all(root.join("docs")).expect("create docs dir");
    fs::write(root.join("docs/report.md"), "# Q3").expect("write report");
    fs::write(root.join("README.md"), "hello").expect("write readme");

    let files = WorkspaceFileMentionSource::new(Some(root.clone()));
    let deliverables =
        DeliverableArtifactMentionSource::new(vec![DeliverableMentionSeed {
            artifact_id: "art-1".into(),
            display_name: "Quarterly Report.pdf".into(),
            subtitle: Some("Q3 finance".into()),
        }]);
    let threads =
        ConversationThreadMentionSource::new(vec![ThreadMentionSeed {
            session_id: "sess-1".into(),
            title: "Report review thread".into(),
            subtitle: None,
        }]);

    let mut machine = MentionSearchMachine::new();
    machine.search_sources_sync(
        "report",
        false,
        &[&files, &deliverables, &threads],
        8,
    );
    assert!(!machine.show_bind_workspace_guide());
    let categories: Vec<MentionCategory> =
        machine.candidates().iter().map(|c| c.category).collect();
    assert!(categories.contains(&MentionCategory::WorkspaceFiles));
    assert!(categories.contains(&MentionCategory::DeliverableArtifacts));
    assert!(categories.contains(&MentionCategory::ConversationThreads));

    // Home unbound workspace: guide row enabled, deliverables + threads
    // remain searchable.
    let unbound_files = WorkspaceFileMentionSource::new(None);
    machine.search_sources_sync(
        "report",
        true,
        &[&unbound_files, &deliverables, &threads],
        8,
    );
    assert!(machine.show_bind_workspace_guide());
    let unbound_cats: Vec<MentionCategory> =
        machine.candidates().iter().map(|c| c.category).collect();
    assert!(!unbound_cats.contains(&MentionCategory::WorkspaceFiles));
    assert!(unbound_cats.contains(&MentionCategory::DeliverableArtifacts));
    assert!(unbound_cats.contains(&MentionCategory::ConversationThreads));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn stale_result_rejection_and_selection_lock_prevent_cursor_jump() {
    let mk = |id: &str| MentionCandidate {
        id: id.to_owned(),
        category: MentionCategory::DeliverableArtifacts,
        title: id.to_owned(),
        hint: None,
        subtitle: None,
        token_kind: ContextChipKind::DeliverableArtifact,
        display_label: id.to_owned(),
        canonical_text: format!("@{id}"),
        reference: None,
        skill: None,
        builtin_action: None,
    };

    let mut machine = MentionSearchMachine::new();
    let seq1 = machine.begin_query("r", false);
    assert!(machine.apply_results(seq1, vec![mk("a"), mk("b"), mk("c")]));
    // User arrows down to "b".
    machine.move_selection(1);
    assert_eq!(
        machine.selected_candidate().map(|c| c.id.as_str()),
        Some("b")
    );

    // Async refresh prepends "z" and moves "b" to index 2 -> selection
    // must stay locked on "b" instead of jumping back to index 0!
    let seq2 = machine.begin_query("re", false);
    assert!(
        machine.apply_results(seq2, vec![mk("z"), mk("a"), mk("b"), mk("c")])
    );
    assert_eq!(machine.selected_index(), 2);
    assert_eq!(
        machine.selected_candidate().map(|c| c.id.as_str()),
        Some("b")
    );

    // Out-of-order stale response from seq1 must be ignored completely.
    assert!(!machine.apply_results(seq1, vec![mk("stale")]));
    assert_eq!(
        machine.selected_candidate().map(|c| c.id.as_str()),
        Some("b")
    );
}

#[test]
fn slash_splits_leading_vs_mid_text_and_keeps_empty_query_safe() {
    let skills = vec![SkillChip {
        id: "flowy/summary".into(),
        title: "Summary".into(),
        summary: "Summarize text".into(),
        argument_hint: Some("<file>".into()),
        official: true,
    }];
    // Leading empty `/` places installed skills BEFORE `/new` and `/clear`.
    let leading_empty =
        search_slash_candidates("", true, &skills, "New", "Clear");
    assert_eq!(leading_empty.len(), 3);
    assert_eq!(leading_empty[0].category, MentionCategory::SlashSkill);
    assert_eq!(leading_empty[0].hint.as_deref(), Some("<file>"));
    assert_eq!(leading_empty[1].id, "cmd:new");
    assert_eq!(leading_empty[1].hint, None);
    assert_eq!(leading_empty[2].id, "cmd:clear");

    // Leading `/new` ranks `/new` first.
    let leading_new =
        search_slash_candidates("new", true, &skills, "New", "Clear");
    assert_eq!(leading_new.first().map(|c| c.id.as_str()), Some("cmd:new"));

    // Mid-text `/` omits built-in commands even when typing `new` or empty.
    let mid_empty = search_slash_candidates("", false, &skills, "New", "Clear");
    assert_eq!(mid_empty.len(), 1);
    assert_eq!(mid_empty[0].category, MentionCategory::SlashSkill);
    let mid_new =
        search_slash_candidates("new", false, &skills, "New", "Clear");
    assert_eq!(mid_new.len(), 0);

    // Non-empty `/c` with multiple skills MUST keep SlashSkill contiguous
    // (zero duplicate category headers in the popover).
    let multi_skills = vec![
        SkillChip {
            id: "flowy/code-review".into(),
            title: "Code Review".into(),
            summary: "Review code".into(),
            argument_hint: None,
            official: true,
        },
        SkillChip {
            id: "flowy/doc-check".into(),
            title: "Doc Check".into(),
            summary: "Check docs".into(),
            argument_hint: None,
            official: true,
        },
        SkillChip {
            id: "flowy/newsletter".into(),
            title: "Newsletter".into(),
            summary: "Write newsletter".into(),
            argument_hint: None,
            official: true,
        },
    ];
    let query_c =
        search_slash_candidates("c", true, &multi_skills, "New", "Clear");
    let transitions = query_c
        .windows(2)
        .filter(|w| w[0].category != w[1].category)
        .count();
    assert!(
        transitions <= 1,
        "slash categories must stay contiguous without split headers: {:?}",
        query_c
            .iter()
            .map(|c| (&c.id, c.category))
            .collect::<Vec<_>>()
    );

    // Exact `/new` outranks prefix skill `Newsletter`.
    let exact_new =
        search_slash_candidates("new", true, &multi_skills, "New", "Clear");
    assert_eq!(exact_new.first().map(|c| c.id.as_str()), Some("cmd:new"));
}

#[test]
fn workspace_subdir_anchored_bfs_bypasses_256_root_cap_with_300_siblings() {
    let root = make_temp_dir("300-siblings");
    for i in 0..300 {
        fs::write(root.join(format!("a_{i:03}.txt")), "x")
            .expect("write sibling");
    }
    let target_dir = root.join("z_nested").join("deep");
    fs::create_dir_all(&target_dir).expect("create z_nested/deep");
    fs::write(target_dir.join("target_module.rs"), "fn main() {}")
        .expect("write target");
    let build_dir = root.join("target").join("debug");
    fs::create_dir_all(&build_dir).expect("create target/debug");
    fs::write(build_dir.join("artifact.bin"), "bin").expect("write bin");

    let source = WorkspaceFileMentionSource::new(Some(root.clone()));
    let direct = source.search("z_nested/deep/target", 6);
    assert!(
        direct
            .iter()
            .any(|c| c.id == "file:z_nested/deep/target_module.rs"),
        "subdir-anchored BFS must bypass 256 root cap: {direct:?}"
    );
    let listing = source.search("z_nested/", 6);
    assert!(
        listing.iter().any(|c| c.id == "file:z_nested/deep"),
        "trailing slash subdir query must list immediate children: {listing:?}"
    );

    // Path traversal, reserved Windows device names, and case-insensitive
    // SKIPPED_WORKSPACE_DIRS (`Target/`) must fail closed.
    let traversal = source.search("../target_module", 6);
    assert_eq!(traversal.len(), 0);
    let skipped_upper = source.search("Target/debug/artifact", 6);
    assert_eq!(skipped_upper.len(), 0);
    let reserved = source.search("CON/foo", 6);
    assert_eq!(reserved.len(), 0);

    // Symlink / NTFS junction directory escaping root must fail closed.
    let outside = make_temp_dir("300-siblings-outside");
    fs::write(outside.join("secret.txt"), "top-secret")
        .expect("write outside secret");
    let link_path = root.join("linked_outside");
    #[cfg(windows)]
    let linked = std::process::Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &link_path.to_string_lossy(),
            &outside.to_string_lossy(),
        ])
        .output()
        .is_ok_and(|o| o.status.success());
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&outside, &link_path).is_ok();
    assert!(
        linked,
        "test fixture must create symlink/NTFS junction at {link_path:?}"
    );
    let escaped = source.search("linked_outside/secret", 6);
    assert_eq!(
        escaped.len(),
        0,
        "symlink/junction subdir must fail closed: {escaped:?}"
    );

    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&outside);
}

#[test]
fn drillable_directory_text_rejects_spaces_backticks_and_invalid_dollar_dirs() {
    let mk_dir = |rel: &str| MentionCandidate {
        id: format!("file:{rel}"),
        category: MentionCategory::WorkspaceFiles,
        title: rel.to_owned(),
        hint: None,
        subtitle: None,
        token_kind: ContextChipKind::WorkspaceFile,
        display_label: rel.to_owned(),
        canonical_text: format!("@{rel}"),
        reference: Some(ContextReference::WorkspaceFile {
            path: PathBuf::from(rel),
            display_label: Some(rel.to_owned()),
            is_dir: true,
        }),
        skill: None,
        builtin_action: None,
    };
    assert_eq!(
        drillable_directory_text(TriggerKind::Mention, &mk_dir("src/ui")),
        Some("@src/ui/".to_owned())
    );
    assert_eq!(
        drillable_directory_text(TriggerKind::Mention, &mk_dir("My Reports")),
        None
    );
    assert_eq!(
        drillable_directory_text(
            TriggerKind::Mention,
            &mk_dir("2026 季度报告")
        ),
        None
    );
    assert_eq!(
        drillable_directory_text(TriggerKind::Mention, &mk_dir("a`b")),
        None
    );
    assert_eq!(
        drillable_directory_text(TriggerKind::DollarAlias, &mk_dir("2026")),
        None
    );
    assert_eq!(
        drillable_directory_text(TriggerKind::DollarAlias, &mk_dir("docs")),
        Some("$docs/".to_owned())
    );
}

#[test]
fn knowledge_source_disambiguates_duplicates_and_filter_tabs_preserve_raw() {
    let seeds: Arc<[KnowledgeMentionSeed]> = Arc::from([
        KnowledgeMentionSeed {
            entry_id: "kb-1".into(),
            source_kind: "wiki".into(),
            name: "Architecture".into(),
            usage: Some("Backend".into()),
            excerpt: "Axum backend notes".into(),
        },
        KnowledgeMentionSeed {
            entry_id: "kb-2".into(),
            source_kind: "wiki".into(),
            name: "Architecture".into(),
            usage: Some("Frontend".into()),
            excerpt: "GPUI frontend notes".into(),
        },
    ]);
    let kb = KnowledgeMentionSource::new(seeds);
    let deliverables =
        DeliverableArtifactMentionSource::new(vec![DeliverableMentionSeed {
            artifact_id: "art-1".into(),
            display_name: "Architecture.pdf".into(),
            subtitle: None,
        }]);

    assert_eq!(
        MentionFilterTab::visible_tabs(false, false),
        &[
            MentionFilterTab::All,
            MentionFilterTab::Files,
            MentionFilterTab::Deliverables,
            MentionFilterTab::Threads,
        ]
    );
    assert_eq!(
        MentionFilterTab::visible_tabs(true, false).last(),
        Some(&MentionFilterTab::Knowledge)
    );

    let mut machine = MentionSearchMachine::new();
    machine.search_sources_sync("arch", false, &[&deliverables, &kb], 6);
    assert_eq!(machine.candidates().len(), 3);

    machine.set_filter_tab(MentionFilterTab::Knowledge);
    assert_eq!(machine.candidates().len(), 2);
    assert_ne!(machine.candidates()[0].id, machine.candidates()[1].id);
    assert_ne!(
        machine.candidates()[0].subtitle,
        machine.candidates()[1].subtitle
    );

    // Cycling back to All restores deliverables from raw_candidates without re-querying.
    machine.cycle_filter_tab(true, false);
    assert_eq!(machine.filter_tab(), MentionFilterTab::All);
    assert_eq!(machine.candidates().len(), 3);
}
