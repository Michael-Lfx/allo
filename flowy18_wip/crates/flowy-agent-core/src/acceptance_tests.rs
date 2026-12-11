//! White-box `acceptance` unit tests exercising crate-private cache,
//! journal compaction, and replay-stat instrumentation.
//!
//! Public-API integration tests live in `crates/flowy-agent-core/tests/acceptance.rs`.

use super::*;

fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "flowy-acceptance-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    fs::create_dir_all(&root).expect("temp root");
    root
}

fn sample_structured_submission() -> crate::PromptSubmission {
    use crate::{
        AttachmentReference, ContextReference, PromptSubmission,
        SkillInvocationRef,
    };
    PromptSubmission {
        text: "summarize attached notes and review deck".to_owned(),
        display_text: Some(
            "/demo /audit summarize attached notes and review deck".to_owned(),
        ),
        skills: vec![
            SkillInvocationRef {
                skill_id: "owner/demo".to_owned(),
                display_label: "demo".to_owned(),
            },
            SkillInvocationRef {
                skill_id: "owner/audit".to_owned(),
                display_label: "audit".to_owned(),
            },
        ],
        references: vec![
            ContextReference::WorkspaceFile {
                path: PathBuf::from("docs/report.md"),
                display_label: Some("report.md".to_owned()),
                is_dir: false,
            },
            ContextReference::DeliverableArtifact {
                artifact_id: "art-001".to_owned(),
                display_name: Some("q4.pptx".to_owned()),
            },
            ContextReference::ConversationThread {
                session_id: "sess-prev".to_owned(),
                title: Some("Q4 Planning".to_owned()),
            },
            ContextReference::ExternalUrl {
                url: "https://example.com/spec".to_owned(),
                display_label: Some("Spec".to_owned()),
            },
            ContextReference::PastedSnippet {
                staging_id: "paste-abc".to_owned(),
                staged_path: Some(PathBuf::from(
                    "composer_staged/paste-abc.txt",
                )),
                byte_len: 42_000,
                line_count: 512,
                preview: Some("line 1 preview".to_owned()),
            },
            ContextReference::ConnectorResource {
                connector_id: "drive".to_owned(),
                resource_id: "doc-99".to_owned(),
                display_label: Some("Roadmap".to_owned()),
            },
            ContextReference::KnowledgeEntry {
                entry_id: "local-kb-1".to_owned(),
                source_kind: Some("profile_local".to_owned()),
                name: Some("Release Checklist".to_owned()),
                usage: Some("Before shipping".to_owned()),
                excerpt: Some("Verify CI and changelog.".to_owned()),
            },
        ],
        attachments: vec![
            AttachmentReference {
                path: PathBuf::from("/external/notes.md"),
                mime: "text/markdown".to_owned(),
                display_name: "notes.md".to_owned(),
                byte_len: 2048,
                staged: false,
            },
            AttachmentReference {
                path: PathBuf::from("/data/composer_staged/shot-1.png"),
                mime: "image/png".to_owned(),
                display_name: "shot-1.png".to_owned(),
                byte_len: 8192,
                staged: true,
            },
        ],
        quote: None,
    }
}

#[test]
fn knowledge_entry_serde_omits_body_and_accepts_minimal_payload() {
    use crate::ContextReference;
    let full = ContextReference::KnowledgeEntry {
        entry_id: "kb-42".to_owned(),
        source_kind: Some("wiki".to_owned()),
        name: Some("Style".to_owned()),
        usage: Some("Docs".to_owned()),
        excerpt: Some("Keep it concise.".to_owned()),
    };
    let json = serde_json::to_string(&full).expect("serialize KnowledgeEntry");
    assert!(!json.contains("\"body\""));
    let roundtrip: ContextReference =
        serde_json::from_str(&json).expect("roundtrip KnowledgeEntry");
    assert_eq!(roundtrip, full);
    assert_eq!(roundtrip.summary_label(), "Style");

    // Backward-compatible minimal deserialization (all optional fields omitted).
    let minimal: ContextReference = serde_json::from_str(
        r#"{"kind":"knowledge_entry","entry_id":"kb-legacy"}"#,
    )
    .expect("deserialize minimal KnowledgeEntry");
    assert_eq!(minimal.summary_label(), "kb-legacy");
}

#[test]
fn tail_cache_hits_unchanged_and_incrementally_parses_appends_including_torn_tail()
 {
    let root = temp_root("tail-cache-incremental");
    let queue = AcceptanceQueue::new(&root);
    // Write enough entries so file exceeds 4096 bytes (exercises separate
    // head and tail boundary slices).
    let padding = "x".repeat(256);
    for i in 0..24_u64 {
        let _ = queue
            .accept(Some("sess"), &format!("msg-{i}-{padding}"), 1_000 + i)
            .expect("accept");
    }
    let path = AcceptanceQueue::path(&root);
    assert!(fs::metadata(&path).unwrap().len() > 4096);

    let _ = take_replay_stats();
    let initial = queue.all().expect("initial replay");
    assert_eq!(initial.len(), 24);
    assert_eq!(
        take_replay_stats(),
        ReplayStats {
            cache_hits: 0,
            tail_parses: 0,
            full_replays: 1
        }
    );

    // Unchanged second read must hit cache directly without full replay.
    let cached_read = queue.all().expect("cached replay");
    assert_eq!(cached_read, initial);
    assert_eq!(
        take_replay_stats(),
        ReplayStats {
            cache_hits: 1,
            tail_parses: 0,
            full_replays: 0
        }
    );

    // Append a torn trailing fragment without `\n`: parsed_len must NOT
    // advance across the partial fragment, and incremental tail read must
    // tolerate it cleanly.
    let raw_before_torn = fs::read(&path).expect("read before torn");
    {
        let mut handle = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open append");
        handle
            .write_all(br#"{"event":"accepted","id":"torn-"#)
            .expect("write torn");
    }
    let with_torn = queue.all().expect("replay with torn");
    assert_eq!(with_torn.len(), 24);
    assert_eq!(
        take_replay_stats(),
        ReplayStats {
            cache_hits: 0,
            tail_parses: 1,
            full_replays: 0
        }
    );

    // Complete the torn fragment externally into a valid `\n`-terminated
    // line; incremental tail parse must pick up ONLY from previous
    // `parsed_len` (`raw_before_torn.len()`).
    let completed_line = JournalEntry::Accepted {
        id: "ext-completed".into(),
        session_hint: Some("sess".into()),
        text: "completed externally".into(),
        at_ms: 2_000,
        strict_target: false,
        dispatch_request_id: None,
        router_session_id: None,
        origin_message_id: None,
        dispatch_identity: None,
        dispatch_fingerprint: None,
        draft_target: None,
        expected_task_version: None,
        dependency: None,
        expected_deliverables: Vec::new(),
        expected_write_paths: Vec::new(),
        submission: None,
    };
    let mut repaired_bytes = raw_before_torn;
    repaired_bytes
        .extend_from_slice(&serde_json::to_vec(&completed_line).unwrap());
    repaired_bytes.push(b'\n');
    fs::write(&path, &repaired_bytes).expect("write completed");

    let after_complete = queue.all().expect("replay after external line");
    assert_eq!(after_complete.len(), 25);
    assert_eq!(after_complete[24].id, "ext-completed");
    assert_eq!(
        take_replay_stats(),
        ReplayStats {
            cache_hits: 0,
            tail_parses: 1,
            full_replays: 0
        }
    );

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn tail_cache_fails_closed_on_truncation_and_same_length_head_or_tail_rewrite()
{
    let root = temp_root("tail-cache-fail-closed");
    let queue = AcceptanceQueue::new(&root);
    let padding = "p".repeat(256);
    for i in 0..30_u64 {
        queue
            .accept(Some("home"), &format!("item-{i:02}-{padding}"), 1_000 + i)
            .expect("accept");
    }
    let path = AcceptanceQueue::path(&root);
    let original = fs::read(&path).expect("read original");
    assert!(original.len() > 8192);

    let _ = take_replay_stats();
    let first = queue.all().expect("prime cache");
    assert_eq!(first.len(), 30);
    assert_eq!(take_replay_stats().full_replays, 1);

    // 1) Same-length external rewrite inside head (first 4096 bytes) must
    //    fail closed via boundary mismatch and fall back to full replay.
    let mut head_mutated = original.clone();
    let needle = b"item-00-p";
    let head_pos = head_mutated
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("needle in head");
    assert!(head_pos < 4096);
    head_mutated[head_pos..head_pos + needle.len()]
        .copy_from_slice(b"item-00-Q");
    assert_eq!(head_mutated.len(), original.len());
    fs::write(&path, &head_mutated).expect("write head mutated");

    let after_head_rewrite = queue.all().expect("replay after head rewrite");
    assert_eq!(take_replay_stats().full_replays, 1);
    assert!(after_head_rewrite[0].text.starts_with("item-00-Q"));

    // 2) Same-length external rewrite inside tail (last 4096 bytes) must
    //    also fail closed and re-read from offset 0.
    let mut tail_mutated = head_mutated.clone();
    let tail_needle = b"item-29-p";
    let tail_pos = tail_mutated
        .windows(tail_needle.len())
        .position(|w| w == tail_needle)
        .expect("needle in tail");
    assert!(tail_pos + 4096 >= tail_mutated.len());
    tail_mutated[tail_pos..tail_pos + tail_needle.len()]
        .copy_from_slice(b"item-29-Z");
    assert_eq!(tail_mutated.len(), head_mutated.len());
    fs::write(&path, &tail_mutated).expect("write tail mutated");

    let after_tail_rewrite = queue.all().expect("replay after tail rewrite");
    assert_eq!(take_replay_stats().full_replays, 1);
    assert!(after_tail_rewrite[29].text.starts_with("item-29-Z"));

    // 3) External truncation (`len < parsed_len`) must invalidate and fall
    //    back to full offset-0 replay.
    let first_line_end = tail_mutated
        .iter()
        .position(|&b| b == b'\n')
        .expect("newline")
        + 1;
    fs::write(&path, &tail_mutated[..first_line_end])
        .expect("truncate externally");
    let after_truncate = queue.all().expect("replay after truncate");
    assert_eq!(take_replay_stats().full_replays, 1);
    assert_eq!(after_truncate.len(), 1);
    assert!(after_truncate[0].text.starts_with("item-00-Q"));

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn tail_cache_stays_bounded_under_max_entries() {
    let mut roots = Vec::new();
    for i in 0..80_usize {
        let root = temp_root(&format!("cache-bound-{i}"));
        let queue = AcceptanceQueue::new(&root);
        queue.accept(None, "bound", 1_000).expect("accept");
        let _ = queue.all().expect("populate cache");
        roots.push(root);
    }
    let len = cache_registry()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .len();
    assert!(
        len <= MAX_CACHE_ENTRIES,
        "cache size {len} exceeded bound {MAX_CACHE_ENTRIES}"
    );
    for root in roots {
        fs::remove_dir_all(&root).expect("cleanup");
    }
}

#[test]
fn accept_never_compacts_while_terminal_transition_compacts_preserving_fidelity_across_reopen()
 {
    let root = temp_root("safe-compact");
    let queue = AcceptanceQueue::new(&root);

    // 1) Append 260 completed receipts -> total > 512 lines if completed,
    //    but first test that `accept` alone NEVER compacts even > 512 lines.
    for i in 0..520_u64 {
        let _ = queue
            .accept(Some("s-init"), &format!("queued-{i}"), 1_000 + i)
            .expect("accept");
    }
    let path = AcceptanceQueue::path(&root);
    let accept_only_bytes = fs::read_to_string(&path).expect("read");
    assert_eq!(
        accept_only_bytes.lines().count(),
        520,
        "accept() must never trigger compaction"
    );

    // 2) Now build a rich mixed-state journal in a second root:
    //    - 250 completed receipts (various attempts, bindings, releases)
    //    - 10 cancelled receipts
    //    - 2 dead receipts (one un-superseded, one superseded via retry_dead)
    //    - 3 non-terminal receipts (Queued, Running, Released-with-backoff)
    let rich_root = temp_root("safe-compact-rich");
    let rich = AcceptanceQueue::new(&rich_root);
    let target = DraftTarget {
        origin: SessionOrigin::Project {
            project_id: Some("proj-compact".into()),
        },
        workspace: Some(SessionWorkspace {
            root: PathBuf::from(r"C:\work\compact"),
        }),
        role: SessionRole::Worker,
    };

    let mut expected_kept_ids = BTreeSet::new();
    for i in 0..250_u64 {
        let r = rich
            .accept_with_target(
                Some("hint-term"),
                &format!("done-{i}"),
                false,
                Some(target.clone()),
                Some(&format!("req-{i}")),
                10_000 + i * 10,
            )
            .expect("accept done");
        rich.take(&r.id, "att-1", 10_001 + i * 10, 5_000)
            .expect("take")
            .expect("claimed");
        if i % 3 == 0 {
            // Multi-attempt with release + bind on attempt 2
            rich.release(&r.id, "att-1", 10_002 + i * 10, 100)
                .expect("release");
            rich.take(&r.id, "att-2", 10_200 + i * 10, 5_000)
                .expect("take 2")
                .expect("claimed 2");
            rich.bind(
                &r.id,
                "att-2",
                &format!("sess-{i}"),
                &format!("sub-{i}"),
                10_201 + i * 10,
            )
            .expect("bind");
            rich.complete(&r.id, "att-2", 10_205 + i * 10)
                .expect("complete");
        } else {
            rich.complete(&r.id, "att-1", 10_005 + i * 10)
                .expect("complete");
        }
    }
    for i in 0..10_u64 {
        let r = rich
            .accept(Some("hint-cancel"), &format!("cancel-{i}"), 20_000 + i)
            .expect("accept cancel");
        assert!(rich.cancel(&r.id, 20_500 + i).expect("cancel"));
        expected_kept_ids.insert(r.id);
    }

    // Dead (un-superseded)
    let dead_keep = rich
        .accept(Some("hint-dead"), "dead keep", 21_000)
        .expect("dead keep");
    rich.take(&dead_keep.id, "att-dead", 21_010, 5_000)
        .expect("take dead")
        .expect("claimed");
    assert!(
        rich.give_up(&dead_keep.id, "att-dead", 21_020)
            .expect("give_up")
    );
    expected_kept_ids.insert(dead_keep.id.clone());

    // Dead + Superseded (must stay dead & cancelled across compaction so
    // retry_dead remains idempotent)
    let dead_sup = rich
        .accept(Some("hint-sup"), "dead superseded", 21_100)
        .expect("dead sup");
    rich.take(&dead_sup.id, "att-sup", 21_110, 5_000)
        .expect("take sup")
        .expect("claimed");
    assert!(
        rich.give_up(&dead_sup.id, "att-sup", 21_120)
            .expect("give_up")
    );
    let retried_from_sup = rich
        .retry_dead(&dead_sup.id, 21_130)
        .expect("retry_dead")
        .expect("requeued");
    expected_kept_ids.insert(dead_sup.id.clone());
    expected_kept_ids.insert(retried_from_sup.id);

    // Non-terminal: Queued (strict_target = true), Running (bound + renewed),
    // Released (with backoff)
    let nt_queued = rich
        .accept_strict(
            "worker-strict",
            "queued non-term",
            Some("req-q"),
            22_000,
        )
        .expect("accept strict");
    expected_kept_ids.insert(nt_queued.id);

    let nt_running = rich
        .accept(Some("hint-run"), "running non-term", 22_100)
        .expect("accept run");
    rich.take(&nt_running.id, "att-run", 22_110, 5_000)
        .expect("take run")
        .expect("claimed");
    rich.bind(&nt_running.id, "att-run", "sess-run", "sub-run", 22_115)
        .expect("bind run");
    rich.renew_lease(&nt_running.id, "att-run", 22_120, 15_000)
        .expect("renew run");
    expected_kept_ids.insert(nt_running.id);

    let nt_released = rich
        .accept(Some("hint-rel"), "released non-term", 22_200)
        .expect("accept rel");
    rich.take(&nt_released.id, "att-rel", 22_210, 5_000)
        .expect("take rel")
        .expect("claimed");
    rich.release(&nt_released.id, "att-rel", 22_220, 3_000)
        .expect("release rel");
    expected_kept_ids.insert(nt_released.id);

    let before_snapshot = rich.all().expect("snapshot before compact");
    let rich_path = AcceptanceQueue::path(&rich_root);
    let lines_before = fs::read_to_string(&rich_path)
        .expect("read before")
        .lines()
        .count();
    assert!(lines_before > COMPACT_MIN_LINES);

    // Trigger terminal compaction on one more completion (note: all prior
    // completions already hit COMPACT_MIN_LINES once line 512 was crossed,
    // and we can also verify compact_with_thresholds directly).
    let final_done = rich
        .accept(Some("hint-final"), "final done", 23_000)
        .expect("final");
    rich.take(&final_done.id, "att-fin", 23_010, 5_000)
        .expect("take fin")
        .expect("claimed");
    assert!(
        rich.complete(&final_done.id, "att-fin", 23_020)
            .expect("complete fin")
    );
    expected_kept_ids.insert(final_done.id);

    let lines_after = fs::read_to_string(&rich_path)
        .expect("read after")
        .lines()
        .count();
    assert!(
        lines_after < lines_before,
        "terminal compaction must prune older terminal records ({lines_after} < {lines_before})"
    );

    // Reopen fresh handle (no cache reuse across handles if invalidated,
    // and full roundtrip verification).
    let _ = take_replay_stats();
    let reopened = AcceptanceQueue::new(&rich_root);
    let after_reopen = reopened.all().expect("replay after compact");
    assert_eq!(
        take_replay_stats().full_replays,
        1,
        "compaction must invalidate cache"
    );

    // Verify exact count: 200 newest terminal + 2 dead + 4 non-terminal
    // (`retried_from_sup`, `nt_queued`, `nt_running`, `nt_released`) = 206.
    assert_eq!(after_reopen.len(), 206);

    let before_by_id: HashMap<String, AcceptedMessage> = before_snapshot
        .into_iter()
        .map(|r| (r.id.clone(), r))
        .collect();
    for kept in &after_reopen {
        if let Some(prev) = before_by_id.get(&kept.id) {
            assert_eq!(
                kept, prev,
                "compacted receipt {} must roundtrip 100% losslessly",
                kept.id
            );
        }
    }
    for id in &expected_kept_ids {
        assert!(
            after_reopen.iter().any(|r| &r.id == id),
            "expected kept receipt {id} missing after compaction"
        );
    }
    // `retry_dead` on superseded dead receipt must still be rejected!
    assert!(
        reopened
            .retry_dead(&dead_sup.id, 30_000)
            .expect("idempotent retry_dead")
            .is_none()
    );
    // Un-superseded dead receipt must still be retryable!
    assert!(
        reopened
            .retry_dead(&dead_keep.id, 30_001)
            .expect("retry_dead on kept dead")
            .is_some()
    );

    // Also test deterministic helper `compact_with_thresholds` does not
    // compact when below threshold.
    let small_root = temp_root("compact-threshold");
    let small = AcceptanceQueue::new(&small_root);
    for i in 0..5_u64 {
        let r = small.accept(None, &format!("s-{i}"), 1_000 + i).unwrap();
        small.take(&r.id, "a", 1_010 + i, 5_000).unwrap().unwrap();
        small.complete(&r.id, "a", 1_020 + i).unwrap();
    }
    assert!(
        !small
            .compact_with_thresholds(100, 1024 * 1024)
            .expect("below threshold")
    );

    fs::remove_dir_all(&root).expect("cleanup");
    fs::remove_dir_all(&rich_root).expect("cleanup");
    fs::remove_dir_all(&small_root).expect("cleanup");
}

#[test]
fn prompt_submission_four_path_persistence_and_legacy_compat() {
    use crate::{MAX_SKILL_INVOCATIONS, PromptSubmission};

    assert_eq!(MAX_SKILL_INVOCATIONS, 5);
    assert!(PromptSubmission::default().is_empty());
    assert!(
        PromptSubmission {
            text: "   ".to_owned(),
            ..PromptSubmission::default()
        }
        .is_empty()
    );

    let submission = sample_structured_submission();
    assert!(!submission.is_empty());

    // Path (a): Normal write & read back (both draft/router and strict worker).
    let root = temp_root("submission-4path");
    let queue = AcceptanceQueue::new(&root);
    let draft_target = DraftTarget {
        origin: SessionOrigin::Home,
        workspace: None,
        role: SessionRole::Router,
    };
    let accepted = queue
        .accept_with_submission(
            Some("router-1"),
            submission.clone(),
            false,
            Some(draft_target.clone()),
            1_000,
        )
        .expect("accept structured submission");
    assert!(accepted.submission.is_some());
    assert_eq!(accepted.submission.as_ref(), Some(&submission));
    assert_eq!(accepted.text, submission.text);

    let strict_origin = DispatchOrigin {
        router_session_id: Some("router-1".to_owned()),
        origin_message_id: Some("submission-origin-1".to_owned()),
        dispatch_identity: Some("req:worker-sub-1".to_owned()),
        dispatch_fingerprint: Some("fp-1".to_owned()),
        expected_task_version: Some(1),
        ..DispatchOrigin::default()
    };
    let worker_receipt = queue
        .accept_strict_with_submission(
            "w-1",
            submission.clone(),
            Some("worker-sub-1"),
            strict_origin,
            1_050,
        )
        .expect("accept strict structured submission");
    assert!(worker_receipt.submission.is_some());
    assert_eq!(worker_receipt.submission.as_ref(), Some(&submission));

    let reloaded = AcceptanceQueue::new(&root)
        .get(&accepted.id)
        .expect("read back")
        .expect("receipt exists");
    assert!(reloaded.submission.is_some());
    assert_eq!(reloaded.submission.as_ref(), Some(&submission));
    assert_eq!(reloaded.draft_target.as_deref(), Some(&draft_target));

    // Path (b): Suspend/resume pass-through (queued -> claimed -> bound ->
    // released -> re-claimed -> completed AND dead -> retry_dead).
    let claimed = queue
        .take(&accepted.id, "att-1", 1_100, 10_000)
        .expect("take")
        .expect("claimed");
    assert!(claimed.submission.is_some());
    assert_eq!(claimed.submission.as_ref(), Some(&submission));
    assert!(
        queue
            .bind(&accepted.id, "att-1", "router-1", "sub-1", 1_150)
            .expect("bind")
    );
    assert!(
        queue
            .release(&accepted.id, "att-1", 1_200, 50)
            .expect("release")
    );
    let resumed = queue
        .take(&accepted.id, "att-2", 1_300, 10_000)
        .expect("re-take")
        .expect("resumed");
    assert!(resumed.submission.is_some());
    assert_eq!(resumed.submission.as_ref(), Some(&submission));
    assert!(
        queue
            .complete(&accepted.id, "att-2", 1_400)
            .expect("complete")
    );
    let drained = queue
        .get(&accepted.id)
        .expect("get drained")
        .expect("drained receipt");
    assert!(drained.submission.is_some());
    assert_eq!(drained.submission.as_ref(), Some(&submission));

    // Dead -> retry_dead preserves `submission` on the replacement receipt.
    let w_claimed = queue
        .take(&worker_receipt.id, "w-att-1", 1_500, 10_000)
        .expect("take worker")
        .expect("claimed worker");
    assert_eq!(w_claimed.submission.as_ref(), Some(&submission));
    assert!(
        queue
            .give_up(&worker_receipt.id, "w-att-1", 1_600)
            .expect("give up")
    );
    let retried = queue
        .retry_dead(&worker_receipt.id, 1_700)
        .expect("retry_dead")
        .expect("replacement receipt");
    assert!(retried.submission.is_some());
    assert_eq!(retried.submission.as_ref(), Some(&submission));

    // Plain receipt written alongside structured ones must not inherit stale submission.
    let plain = queue
        .accept(Some("router-1"), "plain prompt", 1_800)
        .expect("plain accept");
    assert!(plain.submission.is_none());

    // Path (d): Compaction + cold rebuild rebinding + legacy JSONL compatibility.
    assert!(
        queue
            .compact_with_thresholds(1, 0)
            .expect("compact structured journal")
    );
    // Append a legacy journal line lacking `submission` directly to disk.
    let journal_path = AcceptanceQueue::path(&root);
    {
        let mut handle = std::fs::OpenOptions::new()
            .append(true)
            .open(&journal_path)
            .expect("open journal");
        writeln!(
            handle,
            r#"{{"event":"accepted","id":"legacy-001","session_hint":"home","text":"legacy prompt","at_ms":1900}}"#
        )
        .expect("write legacy line");
    }
    cache_invalidate(&normalize_cache_path(&journal_path));
    let _ = take_replay_stats();
    let cold_queue = AcceptanceQueue::new(&root);
    let recovered_all = cold_queue.all().expect("cold rebuild replay");
    assert_eq!(
        take_replay_stats().full_replays,
        1,
        "cold rebuild must replay from offset 0 without warm cache"
    );
    let recovered = recovered_all
        .iter()
        .find(|item| item.id == retried.id)
        .expect("recovered retried structured receipt");
    // Mandatory reverse assertion preventing silent fallback to `None`.
    assert!(
        recovered.submission.is_some(),
        "cold rebuild and compaction must preserve PromptSubmission"
    );
    assert_eq!(recovered.submission.as_ref(), Some(&submission));
    let recovered_legacy = recovered_all
        .iter()
        .find(|item| item.id == "legacy-001")
        .expect("legacy receipt deserializes cleanly");
    assert!(
        recovered_legacy.submission.is_none(),
        "legacy journal entry without submission must deserialize as None"
    );
    assert_eq!(recovered_legacy.text, "legacy prompt");

    // Path (c): Abnormal recovery / journal overwrite + interior corruption
    // must clear cached submission state with zero stale leakage while still
    // rebinding surviving post-corruption structured receipts.
    let reset_line = r#"{"event":"accepted","id":"reset-plain","session_hint":"home","text":"after reset","at_ms":2000}"#;
    let corrupt_line = r#"{"event":"accepted","id":"broken-mid"#;
    let post_corrupt_sub = PromptSubmission {
        text: "after corruption".to_owned(),
        display_text: Some("/demo after corruption".to_owned()),
        skills: vec![crate::SkillInvocationRef {
            skill_id: "owner/demo".to_owned(),
            display_label: "demo".to_owned(),
        }],
        references: Vec::new(),
        attachments: Vec::new(),
        quote: None,
    };
    let post_entry = JournalEntry::Accepted {
        id: "post-corrupt-structured".to_owned(),
        session_hint: Some("router-2".to_owned()),
        text: post_corrupt_sub.text.clone(),
        at_ms: 2_100,
        strict_target: false,
        dispatch_request_id: None,
        router_session_id: None,
        origin_message_id: None,
        dispatch_identity: None,
        dispatch_fingerprint: None,
        draft_target: None,
        expected_task_version: None,
        dependency: None,
        expected_deliverables: Vec::new(),
        expected_write_paths: Vec::new(),
        submission: Some(Box::new(post_corrupt_sub.clone())),
    };
    let post_line =
        serde_json::to_string(&post_entry).expect("serialize post entry");
    fs::write(
        &journal_path,
        format!(
            "{reset_line}\n{corrupt_line}\n{post_line}\n{{\"event\":\"torn"
        ),
    )
    .expect("overwrite journal for abnormal recovery");

    let after_abnormal = cold_queue.all().expect("replay after overwrite");
    assert!(
        cold_queue
            .has_interior_corruption()
            .expect("detect corruption")
    );
    assert!(
        after_abnormal.iter().all(|item| item.id != accepted.id),
        "overwritten journal must not leak stale cached receipts"
    );
    let reset_plain = after_abnormal
        .iter()
        .find(|item| item.id == "reset-plain")
        .expect("reset plain receipt");
    assert!(
        reset_plain.submission.is_none(),
        "overwritten plain receipt must not inherit stale submission"
    );
    let post_recovered = after_abnormal
        .iter()
        .find(|item| item.id == "post-corrupt-structured")
        .expect("post-corruption structured receipt");
    assert!(post_recovered.submission.is_some());
    assert_eq!(post_recovered.submission.as_ref(), Some(&post_corrupt_sub));

    // Reference-only and skill-only submissions must synthesize non-empty receipt.text.
    let ref_only = PromptSubmission {
        text: String::new(),
        display_text: None,
        skills: Vec::new(),
        references: vec![crate::ContextReference::ExternalUrl {
            url: "https://example.com/spec".to_owned(),
            display_label: Some("Spec".to_owned()),
        }],
        attachments: Vec::new(),
        quote: None,
    };
    let ref_receipt = cold_queue
        .accept_with_submission(Some("router-1"), ref_only, false, None, 2_500)
        .expect("accept reference-only submission");
    assert_eq!(ref_receipt.text, "@Spec");
    assert!(ref_receipt.submission.is_some());

    let skill_only = PromptSubmission {
        text: String::new(),
        display_text: None,
        skills: vec![crate::SkillInvocationRef {
            skill_id: "owner/demo@1.0.0".to_owned(),
            display_label: "demo".to_owned(),
        }],
        references: Vec::new(),
        attachments: Vec::new(),
        quote: None,
    };
    let skill_receipt = cold_queue
        .accept_with_submission(
            Some("router-1"),
            skill_only,
            false,
            None,
            2_510,
        )
        .expect("accept skill-only submission");
    assert_eq!(skill_receipt.text, "/demo");
    assert!(skill_receipt.submission.is_some());

    fs::remove_dir_all(root).expect("cleanup");
}
