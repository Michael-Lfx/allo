//! White-box receipt tests cover snapshot fidelity, malformed metadata and transaction conflicts.
use flowy_core::fs;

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
fn snapshot_rejects_stale_rewrite_and_preserves_durable_state() {
    let root = temp_root("stale-write");
    let q = AcceptanceQueue::new(&root);
    let old = q.accept(None, "first", 100).unwrap();
    let before = old.body().unwrap();
    let current = q.take(&old.id, "a", 101, 99).unwrap().unwrap();
    assert!(q.save(Some(before), &old).is_err());
    assert_eq!(
        AcceptanceQueue::new(&root).get(&old.id).unwrap(),
        Some(current)
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn malformed_snapshot_or_mismatched_identity_fails_closed() {
    let root = temp_root("malformed");
    let q = AcceptanceQueue::new(&root);
    let old = q.accept(None, "first", 100).unwrap();
    let mut malformed = old.snapshot().unwrap();
    malformed.body.pop();
    assert!(AcceptedMessage::decode(malformed).is_err());
    let mut wrong = old.snapshot().unwrap();
    wrong.id.push('x');
    assert!(AcceptedMessage::decode(wrong).is_err());
    let mut wrong_root = old.snapshot().unwrap();
    wrong_root.root_session_id = Some("foreign".into());
    assert!(AcceptedMessage::decode(wrong_root).is_err());
    let mut wrong_state = old.snapshot().unwrap();
    wrong_state.status = "completed".into();
    assert!(AcceptedMessage::decode(wrong_state).is_err());
    assert_eq!(q.get(&old.id).unwrap(), Some(old));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn snapshots_are_isolated_across_storage_roots() {
    let mut roots = Vec::new();
    for i in 0..65 {
        let root = temp_root("isolated");
        let q = AcceptanceQueue::new(&root);
        let receipt = q.accept(None, &format!("message-{i}"), 100).unwrap();
        roots.push((root, receipt));
    }
    for (root, receipt) in roots {
        assert_eq!(AcceptanceQueue::new(&root).all().unwrap(), vec![receipt]);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn mixed_snapshot_states_preserve_fidelity_across_reopen() {
    let root = temp_root("many");
    let queue = AcceptanceQueue::new(&root);
    let connection = queue.store(true).unwrap().unwrap();

    for i in 0..520_u64 {
        let _ = queue
            .accept(Some("s-init"), &format!("queued-{i}"), 1_000 + i)
            .expect("accept");
    }
    assert_eq!(queue.pending().unwrap().len(), 520);
    drop(connection);
    // 2) Now build a rich mixed-state store in a second root:
    //    - 250 completed receipts (various attempts, bindings, releases)
    //    - 10 cancelled receipts
    //    - 2 dead receipts (one un-superseded, one superseded via retry_dead)
    //    - 3 non-terminal receipts (Queued, Running, Released-with-backoff)
    let rich_root = temp_root("safe-compact-rich");
    let rich = AcceptanceQueue::new(&rich_root);
    let connection = rich.store(true).unwrap().unwrap();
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

    // Dead + Superseded (must stay dead & cancelled across reopening so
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

    drop(connection);
    let reopened = AcceptanceQueue::new(&rich_root);
    let after_reopen = reopened.all().unwrap();
    assert_eq!(after_reopen.len(), before_snapshot.len() + 1);
    assert_eq!(reopened.visible_at(23030).unwrap().len(), 5);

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
            "expected kept receipt {id} missing after reopening"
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

    let small_root = temp_root("compact-threshold");
    let small = AcceptanceQueue::new(&small_root);
    for i in 0..5_u64 {
        let r = small.accept(None, &format!("s-{i}"), 1_000 + i).unwrap();
        small.take(&r.id, "a", 1_010 + i, 5_000).unwrap().unwrap();
        small.complete(&r.id, "a", 1_020 + i).unwrap();
    }
    assert_eq!(small.all().unwrap().len(), 5);
    assert_eq!(small.active().unwrap().len(), 0);
    fs::remove_dir_all(&root).expect("cleanup");
    fs::remove_dir_all(&rich_root).expect("cleanup");
    fs::remove_dir_all(&small_root).expect("cleanup");
}

#[test]
fn prompt_submission_four_path_persistence_and_reopen() {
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

    // Reopen all committed states, including ordinary receipts with no structured payload.
    let cold_queue = AcceptanceQueue::new(&root);
    let recovered_all = cold_queue.all().unwrap();

    let recovered = recovered_all
        .iter()
        .find(|item| item.id == retried.id)
        .expect("recovered retried structured receipt");
    // Mandatory reverse assertion preventing silent fallback to `None`.
    assert!(
        recovered.submission.is_some(),
        "cold rebuild and reopening must preserve PromptSubmission"
    );
    assert_eq!(recovered.submission.as_ref(), Some(&submission));
    assert_eq!(cold_queue.get(&plain.id).unwrap(), Some(plain));
    let mut damaged = accepted.snapshot().unwrap();
    damaged.body.pop();
    assert!(AcceptedMessage::decode(damaged).is_err());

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
    let post = cold_queue
        .accept_with_submission(
            Some("router-2"),
            post_corrupt_sub.clone(),
            false,
            None,
            2100,
        )
        .unwrap();
    let post_recovered = cold_queue.get(&post.id).unwrap().unwrap();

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

#[test]
fn offline_relocation_is_atomic_and_preserves_receipt_identity() {
    let root = temp_root("relocate");
    let queue = AcceptanceQueue::new(&root);
    let target = DraftTarget {
        origin: SessionOrigin::Home,
        workspace: Some(SessionWorkspace {
            root: PathBuf::from("/old"),
        }),
        role: SessionRole::Router,
    };
    let first = queue
        .accept_with_submission(
            None,
            sample_structured_submission(),
            false,
            Some(target),
            100,
        )
        .unwrap();
    let other = queue.accept(None, "second", 101).unwrap();
    assert!(
        queue
            .relocate_receipts(|value| {
                if value["id"] == first.id {
                    value["draft_target"]["workspace"]["root"] = "/new".into();
                } else {
                    value["id"] = "invalid".into();
                }
            })
            .is_err()
    );
    assert_eq!(queue.get(&first.id).unwrap().unwrap(), first);
    queue
        .relocate_receipts(|value| {
            if value["id"] == first.id {
                value["draft_target"]["workspace"]["root"] = "/new".into();
                value["submission"]["attachments"][1]["path"] =
                    "/new/shot.png".into();
            }
        })
        .unwrap();
    let relocated =
        AcceptanceQueue::new(&root).get(&first.id).unwrap().unwrap();
    assert_eq!(
        relocated.draft_target.unwrap().workspace.unwrap().root,
        PathBuf::from("/new")
    );
    assert_eq!(
        relocated.submission.unwrap().attachments[1].path,
        PathBuf::from("/new/shot.png")
    );
    assert_eq!(queue.get(&other.id).unwrap().unwrap(), other);
    assert!(
        queue
            .take(&first.id, "after-move", 102, 100)
            .unwrap()
            .is_some()
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn prefiltered_queries_preserve_order_cancellation_completed_and_decode_validation()
 {
    let root = temp_root("prefiltered-queries");
    let queue = AcceptanceQueue::new(&root);

    // Missing runtime.sqlite behaves identically to `all()` / `active()`.
    assert_eq!(queue.non_cancelled_work_receipts(None).unwrap().len(), 0);
    assert_eq!(
        queue
            .non_cancelled_work_receipts(Some("r-a"))
            .unwrap()
            .len(),
        0
    );
    assert_eq!(queue.receipts_for_roots(&["r-a"], &[]).unwrap().len(), 0);
    assert_eq!(queue.child_work_receipts(&["r-a"], &[]).unwrap().len(), 0);

    for i in 0..20_u64 {
        let noise = queue.accept(None, "cancelled history", 10 + i).unwrap();
        assert!(queue.cancel(&noise.id, 10 + i).unwrap());
    }

    let origin_for = |router: &str| DispatchOrigin {
        router_session_id: Some(router.to_owned()),
        ..DispatchOrigin::default()
    };
    let a_queued = queue
        .accept_strict_with_origin(
            "w-a1",
            "a queued",
            Some("req-a1"),
            origin_for("r-a"),
            100,
        )
        .unwrap();
    let a_completed = queue
        .accept_strict_with_origin(
            "w-a1",
            "a completed",
            Some("req-a2"),
            origin_for("r-a"),
            101,
        )
        .unwrap();
    queue.take(&a_completed.id, "att-a2", 101, 60_000).unwrap();
    assert!(queue.complete(&a_completed.id, "att-a2", 102).unwrap());

    let a_cancelled = queue
        .accept_strict_with_origin(
            "w-a1",
            "a cancelled",
            Some("req-a3"),
            origin_for("r-a"),
            103,
        )
        .unwrap();
    assert!(queue.cancel(&a_cancelled.id, 103).unwrap());

    let a_dead = queue
        .accept_strict_with_origin(
            "w-a1",
            "a dead",
            Some("req-a4"),
            origin_for("r-a"),
            104,
        )
        .unwrap();
    queue.take(&a_dead.id, "att-a4", 104, 60_000).unwrap();
    assert!(queue.give_up(&a_dead.id, "att-a4", 105).unwrap());
    let a_retried = queue.retry_dead(&a_dead.id, 106).unwrap().unwrap();

    let _a_user = queue.accept(Some("r-a"), "router input", 107).unwrap();

    let b_completed = queue
        .accept_strict_with_origin(
            "w-b1",
            "b completed",
            Some("req-b1"),
            origin_for("r-b"),
            108,
        )
        .unwrap();
    queue.take(&b_completed.id, "att-b1", 108, 60_000).unwrap();
    assert!(queue.complete(&b_completed.id, "att-b1", 109).unwrap());

    let all = queue.all().unwrap();
    let expected_a_work: Vec<_> = all
        .iter()
        .filter(|r| {
            r.is_work_receipt()
                && !r.cancelled
                && r.router_session_id.as_deref() == Some("r-a")
        })
        .cloned()
        .collect();
    assert_eq!(
        queue.non_cancelled_work_receipts(Some("r-a")).unwrap(),
        expected_a_work
    );
    assert!(
        expected_a_work
            .iter()
            .any(|r| r.id == a_completed.id && r.completed_at_ms.is_some())
    );
    assert!(expected_a_work.iter().any(|r| r.id == a_retried.id));

    let expected_all_work: Vec<_> = all
        .iter()
        .filter(|r| {
            r.is_work_receipt() && !r.cancelled && r.router_session_id.is_some()
        })
        .cloned()
        .collect();
    assert_eq!(
        queue.non_cancelled_work_receipts(None).unwrap(),
        expected_all_work
    );

    let expected_roots: Vec<_> = all
        .iter()
        .filter(|r| {
            r.router_session_id.as_deref().or(r.session_hint.as_deref())
                == Some("r-a")
                || r.id == b_completed.id
        })
        .cloned()
        .collect();
    assert_eq!(
        queue
            .receipts_for_roots(&["r-a", "r-a"], &[b_completed.id.as_str()])
            .unwrap(),
        expected_roots
    );

    let expected_child_work: Vec<_> = all
        .iter()
        .filter(|r| {
            let active = !r.cancelled && r.completed_at_ms.is_none();
            let dead_cancelled = r.cancelled
                && r.dead
                && r.router_session_id.as_deref().or(r.session_hint.as_deref())
                    == Some("r-a");
            active || dead_cancelled || r.id == a_completed.id
        })
        .cloned()
        .collect();
    let actual_child_work = queue
        .child_work_receipts(&["r-a", "w-a1"], &[a_completed.id.as_str()])
        .unwrap();
    assert_eq!(actual_child_work, expected_child_work);
    assert!(
        actual_child_work
            .iter()
            .any(|r| r.id == a_dead.id && r.dead && r.cancelled)
    );
    assert!(actual_child_work.iter().any(|r| r.id == a_completed.id));

    // Decode integrity check still rejects status/body mismatches with InvalidData.
    let mut corrupt_msg = a_queued;
    corrupt_msg.id = "corrupt-work".to_owned();
    corrupt_msg.router_session_id = Some("r-corrupt".to_owned());
    corrupt_msg.cancelled = true;
    let mut corrupt_snap = corrupt_msg.snapshot().unwrap();
    corrupt_snap.status = "queued".to_owned();
    RuntimeStore::shared_receipt_store(&root, true)
        .unwrap()
        .unwrap()
        .apply_receipt_changes(&[ReceiptChange {
            before: None,
            after: corrupt_snap,
        }])
        .unwrap();
    assert_eq!(
        queue
            .non_cancelled_work_receipts(Some("r-corrupt"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        queue
            .receipts_for_roots(&["r-corrupt"], &[])
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        queue
            .child_work_receipts(&["r-corrupt"], &[])
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn release_unstarted_enforces_attempt_fence_side_effects_backoff_and_prior_attempts()
 {
    let root = temp_root("release-unstarted-fence");
    let queue = AcceptanceQueue::new(&root);

    // 1) First claim (attempts: 0 -> 1) rolled back with 0ms backoff returns Queued
    //    with cleared metadata and immediate re-claimability.
    let rcpt = queue.accept(Some("s-1"), "hello", 1_000).unwrap();
    let taken = queue
        .take(&rcpt.id, "att-1", 1_010, 5_000)
        .unwrap()
        .unwrap();
    assert_eq!(taken.attempts, 1);
    assert!(
        queue
            .bind(&rcpt.id, "att-1", "s-1", "sub-1", 1_015)
            .unwrap()
    );
    // Stale/mismatched attempt fence must refuse rollback.
    assert_eq!(
        queue
            .release_unstarted(&rcpt.id, "wrong-attempt", 1_020, 5_000)
            .unwrap(),
        None
    );
    assert_eq!(
        queue
            .release_unstarted(&rcpt.id, "att-1", 1_020, 0)
            .unwrap(),
        Some(ReceiptState::Queued)
    );
    let rolled_zero = queue.get(&rcpt.id).unwrap().unwrap();
    assert_eq!(rolled_zero.attempts, 0);
    assert!(rolled_zero.lease.is_none());
    assert!(rolled_zero.submission_id.is_none());
    assert!(rolled_zero.taken_at_ms.is_none());
    assert!(rolled_zero.last_attempt_id.is_none());
    assert_eq!(rolled_zero.available_at_ms, None);

    // 2) First claim rolled back with 5_000ms backoff preserves bounded backoff
    //    (not claimable before deadline) while keeping attempts == 0.
    let taken2 = queue
        .take(&rcpt.id, "att-2", 1_030, 5_000)
        .unwrap()
        .unwrap();
    assert_eq!(taken2.attempts, 1);
    assert_eq!(
        queue
            .release_unstarted(&rcpt.id, "att-2", 1_040, 5_000)
            .unwrap(),
        Some(ReceiptState::Queued)
    );
    let rolled_backoff = queue.get(&rcpt.id).unwrap().unwrap();
    assert_eq!(rolled_backoff.attempts, 0);
    assert_eq!(rolled_backoff.available_at_ms, Some(6_040));
    assert_eq!(queue.pending_at(6_039).unwrap().len(), 0);
    assert_eq!(queue.pending_at(6_040).unwrap().len(), 1);

    // 3) Prior real attempt (attempts == 1) must NOT be reset to 0 when
    //    attempt #2 rolls back unstarted (2 -> 1, Retrying, taken_at_ms kept).
    let real1 = queue
        .take(&rcpt.id, "att-real-1", 6_040, 5_000)
        .unwrap()
        .unwrap();
    assert_eq!(real1.attempts, 1);
    assert!(queue.release(&rcpt.id, "att-real-1", 6_100, 100).unwrap());
    let claim2 = queue
        .take(&rcpt.id, "att-prestart-2", 6_200, 5_000)
        .unwrap()
        .unwrap();
    assert_eq!(claim2.attempts, 2);
    assert!(
        queue
            .bind(&rcpt.id, "att-prestart-2", "s-1", "sub-prestart-2", 6_210)
            .unwrap()
    );
    assert_eq!(
        queue
            .release_unstarted(&rcpt.id, "att-prestart-2", 6_220, 2_500)
            .unwrap(),
        Some(ReceiptState::Retrying)
    );
    let preserved = queue.get(&rcpt.id).unwrap().unwrap();
    assert_eq!(preserved.attempts, 1);
    assert_eq!(preserved.taken_at_ms, Some(6_040));
    assert!(preserved.lease.is_none());
    assert!(preserved.submission_id.is_none());
    assert_eq!(preserved.available_at_ms, Some(8_720));

    // 4) Any recorded external effect or verification hold MUST refuse rollback.
    let eff_rcpt = queue.accept(Some("s-2"), "mutating", 9_000).unwrap();
    queue
        .take(&eff_rcpt.id, "att-eff", 9_010, 5_000)
        .unwrap()
        .unwrap();
    assert!(
        queue
            .record_effect_dispatched(
                &eff_rcpt.id,
                "att-eff",
                PendingExternalEffect {
                    attempt_id: "att-eff".into(),
                    call_id: "call-1".into(),
                    tool_name: "write_file".into(),
                    target_summary: "out.txt".into(),
                    args_hash: "h1".into(),
                    isolated_staging: false,
                    outcome: EffectOutcome::Unknown,
                },
                9_015,
            )
            .unwrap()
    );
    assert_eq!(
        queue
            .release_unstarted(&eff_rcpt.id, "att-eff", 9_020, 1_000)
            .unwrap(),
        None
    );
    assert_eq!(queue.get(&eff_rcpt.id).unwrap().unwrap().attempts, 1);

    let nv_rcpt = queue.accept(Some("s-3"), "verify", 9_100).unwrap();
    queue
        .take(&nv_rcpt.id, "att-nv", 9_110, 5_000)
        .unwrap()
        .unwrap();
    assert!(
        queue
            .mark_needs_verification(&nv_rcpt.id, "uncertain", 9_115)
            .unwrap()
    );
    assert_eq!(
        queue
            .release_unstarted(&nv_rcpt.id, "att-nv", 9_120, 1_000)
            .unwrap(),
        None
    );
    let nv_after = queue.get(&nv_rcpt.id).unwrap().unwrap();
    assert!(nv_after.needs_verification);
    assert!(nv_after.lease.is_none());
    assert_eq!(nv_after.attempts, 1);
    assert_eq!(
        queue.take(&nv_rcpt.id, "att-nv-2", 9_125, 5_000).unwrap(),
        None
    );

    // 5) Assignment receipts are refused by ordinary `release_unstarted`
    //    (they use `release_unstarted_assignment`).
    let asgn = queue
        .accept_assignment(
            "asgn-1",
            "worker-1",
            PromptSubmission {
                text: "assignment work".into(),
                ..PromptSubmission::default()
            },
            DispatchOrigin {
                router_session_id: Some("router-1".into()),
                origin_message_id: Some("orig-1".into()),
                dispatch_identity: Some("req:asgn-1".into()),
                dispatch_fingerprint: Some("fp-1".into()),
                expected_task_version: Some(1),
                ..DispatchOrigin::default()
            },
            9_200,
        )
        .unwrap();
    queue
        .take_assignment("asgn-1", &asgn.id, "att-asgn", 9_210, 5_000)
        .unwrap()
        .unwrap();
    assert_eq!(
        queue
            .release_unstarted(&asgn.id, "att-asgn", 9_220, 1_000)
            .unwrap(),
        None
    );

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mark_needs_verification_clears_lease_and_blocks_stale_writes_and_reclaim() {
    let root = temp_root("mark-needs-verification");
    let queue = AcceptanceQueue::new(&root);

    let rcpt = queue.accept(Some("s-nv"), "verify effect", 1_000).unwrap();
    let taken = queue
        .take(&rcpt.id, "att-1", 1_010, 5_000)
        .unwrap()
        .unwrap();
    assert_eq!(taken.attempts, 1);
    assert!(
        queue
            .bind(&rcpt.id, "att-1", "s-nv", "sub-1", 1_015)
            .unwrap()
    );
    let effect = PendingExternalEffect {
        attempt_id: "att-1".into(),
        call_id: "call-nv-1".into(),
        tool_name: "write_file".into(),
        target_summary: "report.md".into(),
        args_hash: "hash-nv-1".into(),
        isolated_staging: false,
        outcome: EffectOutcome::Unknown,
    };
    assert!(
        queue
            .record_effect_dispatched(&rcpt.id, "att-1", effect.clone(), 1_020)
            .unwrap()
    );
    assert!(
        queue
            .mark_needs_verification(&rcpt.id, "probe unknown", 1_030)
            .unwrap()
    );

    let reopened = AcceptanceQueue::new(&root);
    let held = reopened.get(&rcpt.id).unwrap().unwrap();
    assert!(held.needs_verification);
    assert!(!held.dead);
    assert!(!held.cancelled);
    assert!(held.completed_at_ms.is_none());
    assert!(held.lease.is_none());
    assert_eq!(held.attempts, 1);
    assert_eq!(held.taken_at_ms, Some(1_010));
    assert_eq!(held.last_attempt_id.as_deref(), Some("att-1"));
    assert_eq!(held.pending_effects, vec![effect.clone()]);
    assert_eq!(held.failure_class, Some(FailureClass::Transient));
    assert_eq!(held.last_error.as_deref(), Some("probe unknown"));

    let (snap, intake) = {
        let store = reopened.store(false).unwrap().unwrap();
        let snap = store.receipt_snapshot(&rcpt.id).unwrap().unwrap();
        let rid = flowy_agent_store::ReceiptId::new(&rcpt.id).unwrap();
        let intake = store.get_intake(&rid).unwrap().unwrap();
        (snap, intake)
    };
    assert_eq!(snap.status, "needs_verification");
    assert!(snap.lease_until_ms.is_none());
    assert_eq!(snap.attempt_id.as_deref(), Some("att-1"));
    assert_eq!(
        intake.status,
        flowy_agent_store::IntakeStatus::NeedsVerification
    );
    assert!(intake.assigned_slot.is_none());
    assert!(intake.lease_until_ms.is_none());
    assert_eq!(
        intake
            .attempt_id
            .as_ref()
            .map(flowy_agent_store::AttemptId::as_str),
        Some("att-1")
    );
    assert_eq!(intake.attempts, 1);

    // Stale-lease write-backs using the invalidated attempt must all be refused.
    assert!(
        !queue
            .bind(&rcpt.id, "att-1", "s-nv", "sub-2", 1_040)
            .unwrap()
    );
    assert!(!queue.renew_lease(&rcpt.id, "att-1", 1_041, 5_000).unwrap());
    assert!(
        !queue
            .record_effect_dispatched(
                &rcpt.id,
                "att-1",
                PendingExternalEffect {
                    attempt_id: "att-1".into(),
                    call_id: "call-nv-2".into(),
                    tool_name: "write_file".into(),
                    target_summary: "second.md".into(),
                    args_hash: "hash-nv-2".into(),
                    isolated_staging: false,
                    outcome: EffectOutcome::Unknown,
                },
                1_042,
            )
            .unwrap()
    );
    assert!(!queue.release(&rcpt.id, "att-1", 1_043, 100).unwrap());
    assert_eq!(
        queue
            .release_unstarted(&rcpt.id, "att-1", 1_044, 100)
            .unwrap(),
        None
    );
    assert!(!queue.complete(&rcpt.id, "att-1", 1_045).unwrap());
    assert!(!queue.complete_reconciled(&rcpt.id, "att-1", 1_046).unwrap());
    assert!(!queue.give_up(&rcpt.id, "att-1", 1_047).unwrap());
    assert!(
        !queue
            .give_up_with_note(
                &rcpt.id,
                "att-1",
                RetryBlockNote {
                    failure_class: FailureClass::Deterministic,
                    needs_verification: false,
                    error: "stale".into(),
                },
                1_048,
            )
            .unwrap()
    );

    // Re-claiming must stay blocked both before and after original lease expiry.
    assert_eq!(queue.pending_at(1_050).unwrap().len(), 0);
    assert_eq!(queue.pending_at(7_000).unwrap().len(), 0);
    assert_eq!(queue.take(&rcpt.id, "att-2", 1_050, 5_000).unwrap(), None);
    assert_eq!(queue.take(&rcpt.id, "att-2", 7_000, 5_000).unwrap(), None);

    let after = AcceptanceQueue::new(&root).get(&rcpt.id).unwrap().unwrap();
    assert_eq!(after, held);
    assert_eq!(after.pending_effects, vec![effect]);
    assert_eq!(after.attempts, 1);

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn pending_and_visible_at_matches_separate_queries_across_lifecycle_states() {
    fn pending_ids(items: &[AcceptedMessage]) -> Vec<&str> {
        items.iter().map(|r| r.id.as_str()).collect()
    }

    fn visible_states(
        items: &[(AcceptedMessage, ReceiptState)],
    ) -> Vec<(&str, ReceiptState)> {
        items
            .iter()
            .map(|(r, state)| (r.id.as_str(), *state))
            .collect()
    }

    let root = temp_root("pending-visible-snapshot");
    let queue = AcceptanceQueue::new(&root);

    // Empty / missing store matches separate queries.
    let (empty_pending, empty_visible) =
        queue.pending_and_visible_at(1_000).unwrap();
    assert_eq!(empty_pending.len(), 0);
    assert_eq!(empty_visible.len(), 0);
    assert_eq!(empty_pending, queue.pending_at(1_000).unwrap());
    assert_eq!(empty_visible, queue.visible_at(1_000).unwrap());

    // Queued
    let queued = queue.accept(Some("s-q"), "queued", 1_000).unwrap();

    // Active lease (expires at 2_100) and shorter lease (expires at 1_500)
    let leased_active =
        queue.accept(Some("s-run"), "active lease", 1_010).unwrap();
    assert!(
        queue
            .take(&leased_active.id, "att-run", 1_100, 1_000)
            .unwrap()
            .is_some()
    );

    let leased_expired =
        queue.accept(Some("s-exp"), "expired lease", 1_020).unwrap();
    assert!(
        queue
            .take(&leased_expired.id, "att-exp", 1_100, 400)
            .unwrap()
            .is_some()
    );

    // Backoff: released retry (available at 2_000) and unstarted release
    // (available at 1_800)
    let backoff_retrying =
        queue.accept(Some("s-bo"), "backoff retry", 1_030).unwrap();
    assert!(
        queue
            .take(&backoff_retrying.id, "att-bo", 1_100, 5_000)
            .unwrap()
            .is_some()
    );
    assert!(
        queue
            .release(&backoff_retrying.id, "att-bo", 1_200, 800)
            .unwrap()
    );

    let backoff_unstarted = queue
        .accept(Some("s-bo0"), "backoff unstarted", 1_035)
        .unwrap();
    assert!(
        queue
            .take(&backoff_unstarted.id, "att-bo0", 1_100, 5_000)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        queue
            .release_unstarted(&backoff_unstarted.id, "att-bo0", 1_200, 600)
            .unwrap(),
        Some(ReceiptState::Queued)
    );

    // Terminal states: completed, cancelled, dead, superseded dead (+ retried),
    // plus non-claimable needs_verification hold
    let completed = queue.accept(Some("s-done"), "completed", 1_040).unwrap();
    assert!(
        queue
            .take(&completed.id, "att-done", 1_100, 5_000)
            .unwrap()
            .is_some()
    );
    assert!(queue.complete(&completed.id, "att-done", 1_150).unwrap());

    let cancelled = queue.accept(Some("s-can"), "cancelled", 1_050).unwrap();
    assert!(queue.cancel(&cancelled.id, 1_160).unwrap());

    let dead = queue.accept(Some("s-dead"), "dead", 1_060).unwrap();
    assert!(
        queue
            .take(&dead.id, "att-dead", 1_100, 5_000)
            .unwrap()
            .is_some()
    );
    assert!(queue.give_up(&dead.id, "att-dead", 1_170).unwrap());

    let needs_verify =
        queue.accept(Some("s-nv"), "needs verify", 1_070).unwrap();
    assert!(
        queue
            .take(&needs_verify.id, "att-nv", 1_100, 5_000)
            .unwrap()
            .is_some()
    );
    assert!(
        queue
            .mark_needs_verification(&needs_verify.id, "unknown", 1_180)
            .unwrap()
    );

    let dead_superseded = queue
        .accept(Some("s-sup"), "dead superseded", 1_080)
        .unwrap();
    assert!(
        queue
            .take(&dead_superseded.id, "att-sup", 1_100, 5_000)
            .unwrap()
            .is_some()
    );
    assert!(
        queue
            .give_up(&dead_superseded.id, "att-sup", 1_190)
            .unwrap()
    );
    let retried = queue
        .retry_dead(&dead_superseded.id, 1_250)
        .unwrap()
        .unwrap();

    for now in [1_499_u64, 1_500, 1_799, 1_800, 1_999, 2_000, 2_099, 2_100] {
        let (pending, visible) = queue.pending_and_visible_at(now).unwrap();
        assert_eq!(pending, queue.pending_at(now).unwrap(), "pending at {now}");
        assert_eq!(visible, queue.visible_at(now).unwrap(), "visible at {now}");
    }

    let (pending_before, visible_before) =
        queue.pending_and_visible_at(1_499).unwrap();
    assert_eq!(
        pending_ids(&pending_before),
        [queued.id.as_str(), retried.id.as_str()]
    );
    assert_eq!(
        visible_states(&visible_before),
        [
            (queued.id.as_str(), ReceiptState::Queued),
            (leased_active.id.as_str(), ReceiptState::Running),
            (leased_expired.id.as_str(), ReceiptState::Running),
            (backoff_retrying.id.as_str(), ReceiptState::Retrying),
            (backoff_unstarted.id.as_str(), ReceiptState::Queued),
            (dead.id.as_str(), ReceiptState::Dead),
            (needs_verify.id.as_str(), ReceiptState::Retrying),
            (retried.id.as_str(), ReceiptState::Queued),
        ]
    );
    for terminal_id in [
        completed.id.as_str(),
        cancelled.id.as_str(),
        dead_superseded.id.as_str(),
    ] {
        assert!(!visible_before.iter().any(|(r, _)| r.id == terminal_id));
        assert!(!pending_before.iter().any(|r| r.id == terminal_id));
    }

    let (pending_at_1500, _) = queue.pending_and_visible_at(1_500).unwrap();
    assert_eq!(
        pending_ids(&pending_at_1500),
        [
            queued.id.as_str(),
            leased_expired.id.as_str(),
            retried.id.as_str(),
        ]
    );

    let (pending_at_1800, _) = queue.pending_and_visible_at(1_800).unwrap();
    assert_eq!(
        pending_ids(&pending_at_1800),
        [
            queued.id.as_str(),
            leased_expired.id.as_str(),
            backoff_unstarted.id.as_str(),
            retried.id.as_str(),
        ]
    );

    let (pending_at_2000, _) = queue.pending_and_visible_at(2_000).unwrap();
    assert_eq!(
        pending_ids(&pending_at_2000),
        [
            queued.id.as_str(),
            leased_expired.id.as_str(),
            backoff_retrying.id.as_str(),
            backoff_unstarted.id.as_str(),
            retried.id.as_str(),
        ]
    );

    let (pending_after, visible_after) =
        queue.pending_and_visible_at(2_100).unwrap();
    assert_eq!(
        pending_ids(&pending_after),
        [
            queued.id.as_str(),
            leased_active.id.as_str(),
            leased_expired.id.as_str(),
            backoff_retrying.id.as_str(),
            backoff_unstarted.id.as_str(),
            retried.id.as_str(),
        ]
    );
    assert_eq!(
        visible_states(&visible_after),
        [
            (queued.id.as_str(), ReceiptState::Queued),
            (leased_active.id.as_str(), ReceiptState::Retrying),
            (leased_expired.id.as_str(), ReceiptState::Retrying),
            (backoff_retrying.id.as_str(), ReceiptState::Retrying),
            (backoff_unstarted.id.as_str(), ReceiptState::Queued),
            (dead.id.as_str(), ReceiptState::Dead),
            (needs_verify.id.as_str(), ReceiptState::Retrying),
            (retried.id.as_str(), ReceiptState::Queued),
        ]
    );

    fs::remove_dir_all(root).unwrap();
}
