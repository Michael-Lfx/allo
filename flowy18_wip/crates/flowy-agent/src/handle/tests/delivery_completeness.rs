use super::{
    ArtifactStore, Engine, LlmConfig, engine_config, work, work_events,
};
use crate::artifact_store::PrepareArtifact;
use flowy_agent_core::{
    DeliveryCommit, QuestionResultRecord, SessionOrigin, SessionRole,
    SubmissionOutcome, TurnObserver, WorkAccessMode, WorkContract,
};
use std::sync::Arc;

struct Observer;
impl TurnObserver for Observer {}

struct Fixture {
    engine: Engine,
    store: ArtifactStore,
    root: tempfile::TempDir,
}

fn contract(revision: u32, names: &[&str]) -> WorkContract {
    let specs = names
        .iter()
        .map(|name| (*name).to_owned())
        .collect::<Vec<_>>();
    let required_items = crate::verify::parse_deliverable_specs(&specs);
    assert_eq!(required_items.len(), names.len());
    WorkContract {
        revision,
        required_items,
        ..WorkContract::default()
    }
}

impl Fixture {
    fn new(names: &[&str]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let engine = Self::open(root.path());
        engine.create_session("router".into(), 1).unwrap();
        engine
            .create_session_with_role(
                "worker".into(),
                2,
                SessionOrigin::Home,
                None,
                SessionRole::Worker,
                Some("router".into()),
                WorkAccessMode::ReadWrite,
            )
            .unwrap();
        let store = ArtifactStore::open(root.path().join("artifacts")).unwrap();
        let fixture = Self {
            engine,
            store,
            root,
        };
        fixture.start("submission-1", contract(1, names));
        fixture
    }

    fn open(root: &std::path::Path) -> Engine {
        Engine::open(
            root.to_owned(),
            engine_config(&LlmConfig::default(), root, root),
            Arc::new(Observer),
        )
        .unwrap()
    }

    fn start(&self, sub: &str, wc: WorkContract) {
        let missing = wc.missing_deliverables(&[]);
        self.engine
            .set_session_work_contract("worker", wc, Some(sub))
            .unwrap();
        self.engine
            .set_submission_outcome(
                "worker",
                sub,
                SubmissionOutcome::Partial { missing },
            )
            .unwrap();
    }

    fn prepare(
        &self,
        sub: &str,
        name: &str,
        key: &str,
    ) -> std::io::Result<String> {
        let path = self.root.path();
        std::fs::write(path.join(name), format!("%PDF-1.4\n{sub}\n%%EOF"))
            .unwrap();
        let receipt = self.store.prepare(PrepareArtifact {
            session_id: "worker".into(),
            submission_id: sub.into(),
            source_root: path.to_owned(),
            relative_path: name.into(),
            source_relative_path: name.into(),
            conversation_import: sub.starts_with("import-"),
            tool_call_id: format!("call-{sub}"),
            delivery_key: key.into(),
            display_name: None,
            origin: SessionOrigin::Home,
        })?;
        assert_eq!(receipt.display_name, name);
        assert_eq!(receipt.delivery_key, key);
        Ok(receipt.artifact_id)
    }

    fn publish(&self, sub: &str, rev: u32, name: &str, key: &str) -> String {
        let id = self.prepare(sub, name, key).unwrap();
        let commit = DeliveryCommit {
            session_id: "worker".into(),
            submission_id: sub.into(),
            artifact_ids: vec![id.clone()],
            completed_successfully: true,
            committed_at_ms: 3,
            origin: SessionOrigin::Home,
            origin_title_snapshot: String::new(),
            dependency: None,
        };
        self.engine
            .record_submission_revision("worker", sub, rev)
            .unwrap();
        self.engine.record_delivery_commit(&commit).unwrap();
        self.store.commit_prepared(&commit).unwrap();
        id
    }

    fn outcome(&self, sub: &str) -> SubmissionOutcome {
        self.engine.session("worker").unwrap().submission_outcomes[sub].clone()
    }

    fn reconcile(&self, rev: u32) {
        work::reconcile_partial_work_for_revision(
            &self.engine,
            &self.store,
            "worker",
            Some(rev),
        );
    }
}

fn partial(names: &[&str]) -> SubmissionOutcome {
    SubmissionOutcome::Partial {
        missing: names.iter().map(|s| (*s).to_owned()).collect(),
    }
}

#[test]
fn del01_published_keys_match_the_contract_in_the_host() {
    for (name, key, accepted) in [
        ("renamed.pdf", "a.pdf", true),
        ("a.pdf", "slot", true),
        ("other.txt", "a", false),
        ("a.pdf", "_scratch", false),
        ("_scratch.pdf", "a", false),
        ("renamed.pdf", "a", true),
    ] {
        let fixture = Fixture::new(&["a.pdf"]);
        assert!(fixture.prepare("empty", "a.pdf", "").is_err());
        let id = fixture.publish("submission-1", 1, name, key);
        let record = fixture.engine.session("worker").unwrap();
        let missing = record
            .work_contract
            .as_ref()
            .unwrap()
            .missing_deliverables(&[(name, key)]);
        assert_eq!(missing.is_empty(), accepted);
        let verified = work_events::verify_submission_deliverables(
            &record,
            Some(&fixture.store),
            Some("submission-1"),
            None,
            false,
            true,
        );
        assert_eq!(verified.missing_items, missing, "{name} / {key}");
        assert_eq!(
            verified.matched_artifact_ids.contains(&id),
            accepted,
            "{name} / {key}"
        );
    }
}

#[test]
fn del01_distinct_ids_and_override_replays_do_not_duplicate_a_pair() {
    let fixture = Fixture::new(&["a.pdf", "b.pdf"]);
    let first = fixture.publish("submission-1", 1, "b.pdf", "a");
    let second = fixture.publish("submission-2", 1, "b.pdf", "a");
    assert_ne!(first, second);
    let record = fixture.engine.session("worker").unwrap();
    let verified = work_events::verify_submission_deliverables(
        &record,
        Some(&fixture.store),
        None,
        Some(1),
        true,
        true,
    );
    assert_eq!(verified.missing_items.len(), 1);
    for _ in 0..2 {
        work::reconcile_partial_work_after_override(
            &fixture.engine,
            &fixture.store,
            "worker",
            Some(1),
            Some(("b.pdf", "a")),
        );
        assert_eq!(
            fixture.outcome("submission-1"),
            SubmissionOutcome::Partial {
                missing: verified.missing_items.clone()
            }
        );
    }
    fixture.publish("submission-3", 1, "a.pdf", "z");
    fixture.reconcile(1);
    assert_eq!(
        fixture.outcome("submission-1"),
        SubmissionOutcome::Completed
    );
}

#[test]
fn del01_unverified_payload_never_promotes_partial() {
    for invalid in [
        "trashed",
        "tampered",
        "missing",
        "deleted",
        "scratch",
        "superseded",
    ] {
        let fixture = Fixture::new(&["a.pdf"]);
        let key = if invalid == "scratch" {
            "_scratch"
        } else {
            "a"
        };
        let id = fixture.publish("import-old", 1, "a.pdf", key);
        let path = fixture
            .root
            .path()
            .join("artifacts/items")
            .join(&id)
            .join("payload");
        match invalid {
            "trashed" => fixture.store.trash(&id).unwrap(),
            "tampered" => {
                let mut bytes = std::fs::read(&path).unwrap();
                bytes[0] ^= 1;
                std::fs::write(path, bytes).unwrap();
            }
            "missing" => std::fs::remove_file(path).unwrap(),
            "deleted" => {
                fixture.store.trash(&id).unwrap();
                fixture.store.permanently_delete(&id).unwrap();
            }
            "superseded" => {
                fixture.publish("import-new", 2, "a.pdf", "a");
                assert!(
                    fixture
                        .store
                        .get(&id)
                        .unwrap()
                        .unwrap()
                        .manifest
                        .superseded
                );
            }
            _ => {}
        }
        let record = fixture.engine.session("worker").unwrap();
        let verified = work_events::verify_submission_deliverables(
            &record,
            Some(&fixture.store),
            None,
            Some(1),
            true,
            true,
        );
        assert_eq!(verified.missing_items, ["a.pdf"], "{invalid}");
        fixture.reconcile(1);
        assert_eq!(
            fixture.outcome("submission-1"),
            partial(&["a.pdf"]),
            "{invalid}"
        );
    }
}

#[test]
fn del01_late_old_revision_uses_the_original_deficit_once_across_reopen() {
    let mut fixture = Fixture::new(&["a.pdf", "b.pdf"]);
    fixture
        .engine
        .record_question_result(
            "router",
            QuestionResultRecord {
                worker_id: "worker".into(),
                submission_id: Some("submission-1".into()),
                contract_revision: 1,
                result_key: "sub:submission-1".into(),
                missing_items: vec!["a.pdf".into(), "b.pdf".into()],
                ..QuestionResultRecord::default()
            },
        )
        .unwrap();
    fixture.start("submission-2", contract(2, &["c.pdf"]));
    fixture.publish("submission-override-1", 1, "b.pdf", "a.pdf");
    fixture.reconcile(1);
    let gap = fixture.outcome("submission-1");
    assert!(
        matches!(&gap, SubmissionOutcome::Partial { missing } if missing.len() == 1),
        "{gap:?}"
    );
    fixture.engine = Fixture::open(fixture.root.path());
    for _ in 0..2 {
        work::reconcile_partial_work_after_override(
            &fixture.engine,
            &fixture.store,
            "worker",
            Some(1),
            Some(("b.pdf", "a.pdf")),
        );
        assert_eq!(fixture.outcome("submission-1"), gap);
    }
    fixture.publish("submission-override-2", 1, "a.pdf", "z");
    fixture.reconcile(1);
    assert_eq!(
        fixture.outcome("submission-1"),
        SubmissionOutcome::Completed
    );
    assert_eq!(fixture.outcome("submission-2"), partial(&["c.pdf"]));
}

#[test]
fn del01_result_body_cannot_expand_historical_requirements() {
    for (item, expected) in [
        ("b.pdf", partial(&["a.pdf"])),
        ("风速", SubmissionOutcome::Completed),
    ] {
        let fixture = Fixture::new(&["a.pdf"]);
        fixture
            .engine
            .record_question_result(
                "router",
                QuestionResultRecord {
                    worker_id: "worker".into(),
                    submission_id: Some("submission-1".into()),
                    contract_revision: 1,
                    result_key: "sub:submission-1".into(),
                    body: format!("缺项：{item}"),
                    missing_items: vec![item.into(), "a.pdf".into()],
                    ..QuestionResultRecord::default()
                },
            )
            .unwrap();
        fixture.start("submission-2", contract(2, &["c.pdf"]));
        fixture.publish("submission-override-1", 1, "a.pdf", "a");
        fixture.reconcile(1);
        assert_eq!(fixture.outcome("submission-1"), expected);
        assert_eq!(fixture.outcome("submission-2"), partial(&["c.pdf"]));
    }
}

#[test]
fn del01_old_partial_without_original_requirements_cannot_reuse_a_receipt() {
    let fixture = Fixture::new(&["a.pdf", "b.pdf"]);
    fixture.publish("submission-1", 1, "b.pdf", "a.pdf");
    fixture
        .engine
        .set_submission_outcome("worker", "submission-1", partial(&["a.pdf"]))
        .unwrap();
    fixture.start("submission-2", contract(2, &["a.pdf"]));
    fixture.publish("submission-2", 2, "a.pdf", "a");
    fixture.reconcile(1);
    assert_eq!(fixture.outcome("submission-1"), partial(&["a.pdf"]));
    fixture.reconcile(2);
    assert_eq!(
        fixture.outcome("submission-2"),
        SubmissionOutcome::Completed
    );
    assert_eq!(fixture.outcome("submission-1"), partial(&["a.pdf"]));
}

#[test]
fn del01_unbound_extra_cannot_borrow_from_another_revision() {
    let fixture = Fixture::new(&["a.pdf"]);
    fixture.publish("submission-1", 1, "a.pdf", "a");
    fixture.start("submission-2", contract(2, &["a.pdf"]));
    work::reconcile_partial_work_after_override(
        &fixture.engine,
        &fixture.store,
        "worker",
        Some(2),
        Some(("a.pdf", "a")),
    );
    assert_eq!(fixture.outcome("submission-2"), partial(&["a.pdf"]));
}

#[test]
fn del01_foreign_delivery_cannot_be_committed_or_used_for_another_session() {
    let fixture = Fixture::new(&["a.pdf"]);
    let id = fixture.publish("submission-1", 1, "a.pdf", "a");
    let mut foreign = fixture.engine.session("worker").unwrap();
    foreign.id = "other-worker".into();
    let commit = &mut foreign.delivery_commits[0];
    commit.session_id.clone_from(&foreign.id);
    assert!(fixture.store.commit_prepared(commit).is_err());
    let verified = work_events::verify_submission_deliverables(
        &foreign,
        Some(&fixture.store),
        None,
        Some(1),
        true,
        true,
    );
    assert_eq!(verified.corrupt_or_unreadable_ids, [id]);
    assert_eq!(verified.delivered_artifact_ids, Vec::<String>::new());
    assert_eq!(verified.missing_items, ["a.pdf"]);
}

#[test]
fn del01_board_recomputation_ignores_trashed_artifacts() {
    let fixture = Fixture::new(&["a.pdf"]);
    let id = fixture.publish("submission-1", 1, "a.pdf", "a");
    let mut record = fixture.engine.session("worker").unwrap();
    record.submission_outcomes.clear();
    let board = || {
        let (sessions, _) = work::compute_board_work_contracts_from_records(
            std::slice::from_ref(&record),
            &std::collections::HashMap::new(),
            None,
            &[],
            Some(super::ArtifactLookup::Live(&fixture.store)),
            &fixture.store.committed_ids().unwrap(),
        );
        sessions["worker"].clone()
    };
    assert_eq!(board().delivered_artifact_ids, std::slice::from_ref(&id));
    assert_eq!(board().missing_items, Vec::<String>::new());
    fixture.store.trash(&id).unwrap();
    let verified = work_events::verify_submission_deliverables(
        &record,
        Some(&fixture.store),
        None,
        Some(1),
        true,
        true,
    );
    assert_eq!(verified.missing_items, ["a.pdf"]);
    let status = board();
    assert_eq!(status.missing_items, verified.missing_items);
    assert_eq!(status.delivered_artifact_ids, Vec::<String>::new());
}

#[test]
fn del01_replayed_legacy_override_stays_in_its_original_revision() {
    let root = tempfile::tempdir().unwrap();
    let handle = super::AgentHandle::with_config(
        root.path().to_owned(),
        LlmConfig::default(),
    );
    let session = handle.create_home_session().unwrap();
    let engine = super::lock(&handle.inner.engine).clone().unwrap();
    let dir = engine
        .session(&session)
        .unwrap()
        .workspace
        .unwrap()
        .root
        .join("outputs/submission-1");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.pdf");
    std::fs::write(&file, b"%PDF-1.4\na.pdf\n%%EOF").unwrap();
    let start = |rev, sub| {
        engine
            .set_session_work_contract(
                &session,
                contract(rev, &["a.pdf"]),
                Some(sub),
            )
            .unwrap();
        engine
            .set_submission_outcome(&session, sub, partial(&["a.pdf"]))
            .unwrap();
    };
    start(1, "submission-1");
    let gate =
        crate::delivery::DeliveryStore::new(root.path().join("delivery"));
    let report = gate.record_report(&file, Vec::new(), 100).unwrap();
    assert_eq!(report.contract_revision, None);
    let deliver = || {
        handle
            .override_deliver_artifact(
                &session,
                &report.id,
                &file.display().to_string(),
            )
            .unwrap()
    };
    let id = deliver();
    let original = handle
        .artifact(&id)
        .unwrap()
        .unwrap()
        .manifest
        .receipt
        .submission_id;
    let before = engine.session(&session).unwrap();
    assert_eq!(before.submission_revisions[&original], 1);
    assert_eq!(
        before.submission_outcomes["submission-1"],
        SubmissionOutcome::Completed
    );
    start(2, "submission-2");
    assert_eq!(deliver(), id);
    let after = engine.session(&session).unwrap();
    assert_eq!(
        after.submission_outcomes["submission-2"],
        partial(&["a.pdf"])
    );
    assert_eq!(after.submission_revisions[&original], 1);
    assert_eq!(after.delivery_commits.len(), before.delivery_commits.len());
}

#[test]
fn del01_replaying_a_trashed_override_cannot_finish_a_partial_work() {
    let root = tempfile::tempdir().unwrap();
    let handle = super::AgentHandle::with_config(
        root.path().to_owned(),
        LlmConfig::default(),
    );
    let session = handle.create_home_session().unwrap();
    let engine = super::lock(&handle.inner.engine).clone().unwrap();
    let workspace = engine.session(&session).unwrap().workspace.unwrap().root;
    let dir = workspace.join("outputs/submission-1");
    std::fs::create_dir_all(&dir).unwrap();
    engine
        .set_session_work_contract(
            &session,
            contract(1, &["a.pdf", "b.pdf"]),
            Some("submission-1"),
        )
        .unwrap();
    engine
        .set_submission_outcome(
            &session,
            "submission-1",
            partial(&["a.pdf", "b.pdf"]),
        )
        .unwrap();
    let gate =
        crate::delivery::DeliveryStore::new(root.path().join("delivery"));
    let publish = |name: &str, stamp| {
        let file = dir.join(name);
        let bytes = format!("%PDF-1.4\n{name}\n%%EOF");
        std::fs::write(&file, &bytes).unwrap();
        let report = gate
            .record_report_bytes_with_revision(
                &file,
                bytes.as_bytes(),
                Vec::new(),
                Some(1),
                stamp,
            )
            .unwrap();
        handle
            .override_deliver_artifact(
                &session,
                &report.id,
                &file.display().to_string(),
            )
            .unwrap()
    };
    let outcome = || {
        engine.session(&session).unwrap().submission_outcomes["submission-1"]
            .clone()
    };
    let a = publish("a.pdf", 100);
    assert_eq!(outcome(), partial(&["b.pdf"]));
    handle.trash_artifact(&a).unwrap();
    let b = publish("b.pdf", 200);
    assert_eq!(outcome(), partial(&["a.pdf"]));
    let file = dir.join("b.pdf");
    let report = gate.latest_report(&file).unwrap().unwrap();
    let replay = handle
        .override_deliver_artifact(
            &session,
            &report.id,
            &file.display().to_string(),
        )
        .unwrap();
    assert_eq!(replay, b);
    assert_eq!(outcome(), partial(&["a.pdf"]));
    assert!(
        handle
            .artifact(&a)
            .unwrap()
            .unwrap()
            .preference
            .trashed_at_ms
            .is_some()
    );
}
