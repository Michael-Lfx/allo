use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use flowy_agent::delivery::DeliveryStore;
use flowy_agent_core::{
    AcceptanceQueue, AcceptedMessage, ContentBlock, DraftTarget, Message,
    MessageSource, PendingCard, Role, ScopedFileEditLock, SessionIndex,
    SessionOrigin, SessionRecord, SessionRole, SessionWorkspace,
};
use flowy_app::session::{Session, SessionStore};
use flowy_obs::{Telemetry, TelemetryConfig};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    IO_REPARSE_TAG_APPEXECLINK, IO_REPARSE_TAG_MOUNT_POINT, InstanceLock,
    MARKER, PENDING, ReparseKind, STAGE_OWNER, STAGING, Stage, VERSION,
    VERSION_1, begin_cutover, classify_reparse_tag, lock_override, open_legacy,
    prepare, retire_legacy, validate_junction_target,
};

struct Fixture {
    temp: Stage,
    old: PathBuf,
    new: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = Stage::new(&std::env::temp_dir()).unwrap();
        let old = temp.0.join("Flowy/Flowy/data");
        let new = temp.0.join("FlowyStudio/data");
        fs::create_dir_all(&old).unwrap();
        Self { temp, old, new }
    }
}

#[test]
fn packages_leave_old_locks_and_existing_studio_files_alone() {
    let f = Fixture::new();
    fs::create_dir_all(&f.new).unwrap();
    fs::write(f.old.join("legacy.txt"), b"keep").unwrap();
    fs::write(f.new.join("existing.txt"), b"mine").unwrap();
    let _legacy = InstanceLock::acquire(&f.old).unwrap();
    let preview = f.temp.0.join("FlowyStudio.1.8.Preview/data");
    for root in [&preview, &f.new] {
        let _gate = super::prepare_packaged(root).unwrap();
        let _lock = InstanceLock::acquire(root).unwrap();
        assert!(!flowy_core::fs::exists(root.join("legacy.txt")).unwrap());
    }
    assert_eq!(fs::read(f.new.join("existing.txt")).unwrap(), b"mine");
    assert_eq!(fs::read(f.old.join("legacy.txt")).unwrap(), b"keep");
    begin_cutover(f.new.parent().unwrap()).unwrap();
    assert!(super::prepare_packaged(&f.new).is_err());
    assert!(super::prepare_packaged(&preview).is_ok());
}

impl Drop for Fixture {
    #[expect(
        clippy::permissions_set_readonly_false,
        reason = "Windows test fixtures must be writable for cleanup"
    )]
    fn drop(&mut self) {
        let lock = self.old.join("instance.lock");
        if let Ok(metadata) = fs::metadata(&lock) {
            let mut permissions = metadata.permissions();
            if permissions.readonly() {
                permissions.set_readonly(false);
                let _ = fs::set_permissions(lock, permissions);
            }
        }
    }
}

fn write(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

#[test]
fn preserves_the_complete_store_and_rebases_owned_paths_once() {
    let fixture = Fixture::new();
    let old_workspace = fixture.old.join("sessions/workspaces/s-1");
    let new_workspace = fixture.new.join("sessions/workspaces/s-1");
    let external = fixture.temp.0.join("Flowy/Flowy/data-other/projects");
    let text = old_workspace.display().to_string();
    SessionIndex {
        active: Some("s-1".into()),
        sessions: vec![
            SessionRecord {
                id: "s-1".into(),
                workspace: Some(SessionWorkspace {
                    root: old_workspace.clone(),
                }),
                messages: vec![Message {
                    id: "message-1".into(),
                    role: Role::User,
                    source: MessageSource::User,
                    content: vec![ContentBlock::Text { text: text.clone() }],
                    display_text: None,
                    submission: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                }],
                pending_cards: vec![PendingCard::Disambiguation {
                    card_id: "choice-1".into(),
                    created_at_ms: 1,
                    prompt: "Choose a report".into(),
                    impact_boundary: String::new(),
                    options: vec![],
                    allow_multi: false,
                    dispatch_receipt_id: None,
                    submission: None,
                }],
                scoped_target_lock: Some(ScopedFileEditLock {
                    rel_path: "report.md".into(),
                    expected_sha256: format!("{:x}", Sha256::digest(b"result")),
                    workspace_root: old_workspace.clone(),
                    project_id: None,
                    card_id: Some("choice-1".into()),
                    origin_message_id: Some("message-1".into()),
                }),
                ..SessionRecord::default()
            },
            SessionRecord {
                id: "s-2".into(),
                workspace: Some(SessionWorkspace {
                    root: external.clone(),
                }),
                ..SessionRecord::default()
            },
        ],
        ..SessionIndex::default()
    }
    .save(&fixture.old)
    .unwrap();
    write(&fixture.old, "sessions/workspaces/s-1/report.md", b"result");
    write(&fixture.old, "preferences.json", br#"{"theme":"dark"}"#);
    write(&fixture.old, "profile.json", br#"{"version":1}"#);
    let auth = Session {
        access_token: "fixture".into(),
        email: "fixture@example.test".into(),
        display_name: "Fixture".into(),
        user_id: Some(42),
    };
    SessionStore::new(fixture.old.clone()).save(&auth).unwrap();
    write(&fixture.old, "skills/installed/example/SKILL.md", b"skill");
    write(&fixture.old, "logs/old.log", b"diagnostics");
    let rules = fixture.old.join("automation");
    fs::create_dir(&rules).unwrap();
    let db = flowy_automation::AutomationStore::open(
        &rules.join("automations.sqlite3"),
    )
    .unwrap();
    let task = flowy_automation::Automation {
        owner_key: None,
        id: flowy_automation::AutomationId::generate(),
        conversation_id: "migration-router".into(),
        title: "History".into(),
        action: flowy_automation::Action::Reminder {
            text: "test".into(),
        },
        trigger: flowy_automation::schedule::TriggerSpec::Once {
            scheduled_at_ms: 2,
        },
        access: flowy_automation::Access::Read,
        enabled: false,
        paused_reason: None,
        grant: None,
        next_run_at_ms: None,
        created_at_ms: 1,
        updated_at_ms: 1,
        context_scope_json: None,
    };
    db.save(&task).unwrap();
    let run = flowy_automation::Run::started(task.id, 1);
    db.save_run(&run).unwrap();
    assert_eq!(db.run(run.id).unwrap().as_ref(), Some(&run));
    drop(db);
    write(
        &fixture.old,
        "artifacts/items/art-1/manifest.json",
        &serde_json::to_vec(&json!({
            "publication_state":"committed",
            "payload_relative_path":"items/art-1/payload",
            "receipt":{"sha256":format!("{:x}", Sha256::digest(b"result"))}
        }))
        .unwrap(),
    );
    write(&fixture.old, "artifacts/items/art-1/payload", b"result");
    let queue = AcceptanceQueue::new(&fixture.old);
    let receipt = queue
        .accept_with_target(
            Some("s-1"),
            "Review report",
            true,
            Some(DraftTarget {
                origin: SessionOrigin::Home,
                workspace: Some(SessionWorkspace {
                    root: old_workspace.clone(),
                }),
                role: SessionRole::Router,
            }),
            None,
            1,
        )
        .unwrap();
    assert!(queue.take(&receipt.id, "a-1", 2, 100).unwrap().is_some());
    assert!(queue.complete(&receipt.id, "a-1", 3).unwrap());
    let original_report = DeliveryStore::new(fixture.old.join("delivery"))
        .record_report_bytes(
            &old_workspace.join("report.md"),
            b"result",
            vec![],
            1,
        )
        .unwrap();

    drop(prepare(&fixture.new, &fixture.old).unwrap());
    assert!(flowy_core::fs::is_file(fixture.new.join(MARKER)));
    let index = SessionIndex::load(&fixture.new).unwrap();
    let current = &index.sessions[0];
    assert_eq!(current.workspace.as_ref().unwrap().root, new_workspace);
    assert_eq!(current.pending_cards[0].card_id(), "choice-1");
    assert_eq!(
        current.scoped_target_lock.as_ref().unwrap().workspace_root,
        new_workspace
    );
    assert_eq!(current.messages[0].text(), text);
    assert_eq!(index.sessions[1].workspace.as_ref().unwrap().root, external);
    assert_eq!(SessionStore::new(fixture.new.clone()).load(), Some(auth));
    let migrated = flowy_automation::AutomationStore::open(
        &fixture.new.join("automation/automations.sqlite3"),
    )
    .unwrap();
    assert_eq!(migrated.get(task.id).unwrap(), Some(task));
    assert_eq!(migrated.run(run.id).unwrap(), Some(run));
    drop(migrated);
    let entries = AcceptanceQueue::new(&fixture.new).replay().unwrap();
    assert_eq!(entries[0].id, receipt.id);
    assert_eq!(entries[0].completed_at_ms, Some(3));
    assert_eq!(
        entries[0]
            .draft_target
            .as_ref()
            .unwrap()
            .workspace
            .as_ref()
            .unwrap()
            .root,
        new_workspace
    );
    let report = DeliveryStore::new(fixture.new.join("delivery"))
        .latest_report(&new_workspace.join("report.md"))
        .unwrap()
        .unwrap();
    assert_eq!(report.id, original_report.id);
    assert_eq!(report.artifact_hash, original_report.artifact_hash);
    for path in [
        "auth/session.json",
        "profile.json",
        "preferences.json",
        "skills/installed/example/SKILL.md",
        "artifacts/items/art-1/payload",
        "automation/automations.sqlite3",
    ] {
        assert_eq!(
            fs::read(fixture.new.join(path)).unwrap(),
            fs::read(fixture.old.join(path)).unwrap()
        );
    }
    assert!(flowy_core::fs::is_file(fixture.old.join("logs/old.log")));
    assert!(
        !flowy_core::fs::exists(fixture.new.join("logs/old.log"))
            .unwrap_or(false)
    );
    assert!(InstanceLock::acquire(&fixture.old).is_err());
    write(&fixture.new, "preferences.json", br#"{"theme":"light"}"#);
    assert!(prepare(&fixture.new, &fixture.old).unwrap().is_none());
    assert_eq!(
        fs::read(fixture.new.join("preferences.json")).unwrap(),
        br#"{"theme":"light"}"#
    );
}

#[test]
fn refuses_an_active_legacy_instance_or_a_populated_destination() {
    let fixture = Fixture::new();
    write(&fixture.old, "preferences.json", b"{}");
    let running = InstanceLock::acquire(&fixture.old).unwrap();
    assert_eq!(
        prepare(&fixture.new, &fixture.old).err().unwrap().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert!(!flowy_core::fs::exists(&fixture.new).unwrap_or(false));
    drop(running);
    write(&fixture.new, "profile.json", br#"{"version":1}"#);
    let error = prepare(&fixture.new, &fixture.old).err().unwrap();
    assert!(error.to_string().contains("FLOWY_DATA_DIR"));
    assert!(!flowy_core::fs::exists(fixture.new.join(MARKER)).unwrap_or(false));
    assert_eq!(
        fs::read(fixture.new.join("profile.json")).unwrap(),
        br#"{"version":1}"#
    );
}

#[test]
fn incomplete_stage_and_invalid_source_never_activate() {
    let fixture = Fixture::new();
    let parent = fixture.new.parent().unwrap();
    fs::create_dir_all(parent).unwrap();
    let abandoned = Stage::new(parent).unwrap();
    write(&abandoned.0, MARKER, super::VERSION);
    write(&fixture.old, "sessions/history.json", b"{");
    assert!(prepare(&fixture.new, &fixture.old).is_err());
    assert!(!flowy_core::fs::exists(&fixture.new).unwrap_or(false));
    assert_eq!(
        fs::read(fixture.old.join("sessions/history.json")).unwrap(),
        b"{"
    );
    assert!(InstanceLock::acquire(&fixture.old).is_ok());
    write(&fixture.old, "sessions/history.json", br#"{"sessions":[]}"#);
    write(
        &fixture.old,
        "artifacts/items/art-1/manifest.json",
        br#"{"publication_state":"committed","payload_relative_path":"items/art-1/payload","receipt":{"sha256":"wrong"}}"#,
    );
    let payload = "artifacts/items/art-1/payload";
    write(&fixture.old, payload, b"original payload");
    let error = prepare(&fixture.new, &fixture.old).err().unwrap();
    assert!(error.to_string().contains("artifact payload hash mismatch"));
    assert!(!flowy_core::fs::exists(&fixture.new).unwrap_or(false));
    assert_eq!(
        fs::read(fixture.old.join(payload)).unwrap(),
        b"original payload"
    );

    let manifest = json!({
        "publication_state":"committed",
        "payload_relative_path":"items/art-1/payload",
        "receipt":{"sha256":format!("{:x}", Sha256::digest(b"original payload"))}
    });
    write(
        &fixture.old,
        "artifacts/items/art-1/manifest.json",
        &serde_json::to_vec(&manifest).unwrap(),
    );
    drop(prepare(&fixture.new, &fixture.old).unwrap());
    assert!(flowy_core::fs::is_file(fixture.new.join(MARKER)));
}

#[test]
fn preserves_unterminated_journal_tail_for_existing_recovery() {
    let fixture = Fixture::new();
    let path = "acceptance/journal.jsonl";
    let journal =
        b"{\"event\":\"completed\",\"id\":\"receipt-1\"}\n{\"event\":";
    write(&fixture.old, path, journal);
    drop(prepare(&fixture.new, &fixture.old).unwrap());
    assert_eq!(fs::read(fixture.new.join(path)).unwrap(), journal);
    assert_eq!(fs::read(fixture.old.join(path)).unwrap(), journal);
}

#[test]
fn empty_roots_do_not_count_as_user_data() {
    let fixture = Fixture::new();
    write(&fixture.old, "logs/old.log", b"old diagnostics");
    drop(prepare(&fixture.new, &fixture.old).unwrap());
    assert_eq!(fs::read(fixture.new.join(MARKER)).unwrap(), VERSION);
    assert!(InstanceLock::acquire(&fixture.old).is_err());
    assert!(
        !flowy_core::fs::exists(fixture.new.join("logs/old.log"))
            .unwrap_or(false)
    );
}

#[test]
fn keeps_existing_diagnostics_during_cutover() {
    let fixture = Fixture::new();
    write(&fixture.old, "preferences.json", b"{}");
    write(&fixture.new, "logs/test.log", b"existing diagnostics");
    drop(prepare(&fixture.new, &fixture.old).unwrap());
    assert!(flowy_core::fs::is_file(fixture.new.join(MARKER)));
    let preserved = fs::read_dir(fixture.new.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("logs/test.log"))
        .find(|path| flowy_core::fs::is_file(path))
        .unwrap();
    assert_eq!(fs::read(preserved).unwrap(), b"existing diagnostics");
}

#[test]
fn a_fresh_install_stays_authoritative_if_legacy_appears_later() {
    let fixture = Fixture::new();
    fs::remove_dir(&fixture.old).unwrap();
    drop(prepare(&fixture.new, &fixture.old).unwrap());
    write(&fixture.new, "preferences.json", br#"{"theme":"dark"}"#);
    write(&fixture.old, "preferences.json", br#"{"theme":"light"}"#);
    assert!(prepare(&fixture.new, &fixture.old).unwrap().is_none());
    assert_eq!(
        fs::read(fixture.new.join("preferences.json")).unwrap(),
        br#"{"theme":"dark"}"#
    );
}

#[test]
fn old_launcher_cannot_reclaim_a_completed_receipt_even_after_new_exits() {
    let fixture = Fixture::new();
    let old_queue = AcceptanceQueue::new(&fixture.old);
    let receipt = old_queue.accept(None, "fixture", 1).unwrap();
    let gate = prepare(&fixture.new, &fixture.old).unwrap();
    let active = InstanceLock::acquire(&fixture.new).unwrap();
    drop(gate);
    let queue = AcceptanceQueue::new(&fixture.new);
    assert!(queue.take(&receipt.id, "new", 2, 100).unwrap().is_some());
    assert!(queue.complete(&receipt.id, "new", 3).unwrap());
    drop(active);
    assert_eq!(
        InstanceLock::acquire(&fixture.old).err().unwrap().kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(old_queue.pending_at(4).unwrap()[0].id, receipt.id);
    assert_eq!(queue.pending_at(4).unwrap(), Vec::<AcceptedMessage>::new());
    assert!(prepare(&fixture.new, &fixture.old).unwrap().is_none());
}

#[test]
fn resumes_after_legacy_is_sealed_before_activation() {
    let fixture = Fixture::new();
    let queue = AcceptanceQueue::new(&fixture.old);
    let receipt = queue.accept(None, "fixture", 1).unwrap();
    let parent = fixture.new.parent().unwrap();
    fs::create_dir_all(parent).unwrap();
    begin_cutover(parent).unwrap();
    let legacy = open_legacy(&fixture.old).unwrap();
    retire_legacy(&legacy).unwrap();
    drop(legacy);
    assert!(!flowy_core::fs::exists(&fixture.new).unwrap_or(false));
    assert!(InstanceLock::acquire(&fixture.old).is_err());

    assert_eq!(
        lock_override(&fixture.new, &fixture.new, &fixture.old)
            .err()
            .unwrap()
            .kind(),
        ErrorKind::WouldBlock
    );
    let abandoned = parent.join(STAGING);
    write(&abandoned, STAGE_OWNER, VERSION);
    write(&abandoned, "data/auth/session.json", b"interrupted copy");
    drop(prepare(&fixture.new, &fixture.old).unwrap());
    assert!(!flowy_core::fs::exists(&abandoned).unwrap_or(false));
    assert!(!flowy_core::fs::exists(parent.join(PENDING)).unwrap_or(false));
    assert_eq!(
        AcceptanceQueue::new(&fixture.new).pending_at(2).unwrap()[0].id,
        receipt.id
    );
    assert!(InstanceLock::acquire(&fixture.old).is_err());
    assert!(prepare(&fixture.new, &fixture.old).unwrap().is_none());
}

#[test]
fn upgrades_the_development_marker_without_importing_the_old_store_again() {
    let fixture = Fixture::new();
    write(&fixture.old, "preferences.json", br#"{"theme":"light"}"#);
    write(&fixture.new, "preferences.json", br#"{"theme":"dark"}"#);
    write(&fixture.new, MARKER, VERSION_1);
    write(&fixture.old, "telemetry/telemetry_opt_out", b"1");
    drop(prepare(&fixture.new, &fixture.old).unwrap());
    assert_eq!(fs::read(fixture.new.join(MARKER)).unwrap(), VERSION);
    assert!(InstanceLock::acquire(&fixture.old).is_err());
    assert_eq!(
        fs::read(fixture.new.join("preferences.json")).unwrap(),
        br#"{"theme":"dark"}"#
    );
    assert!(
        Telemetry::open(TelemetryConfig {
            data_dir: fixture.new.clone(),
            opt_out: false,
        })
        .is_opted_out()
    );
}

#[test]
fn override_to_default_root_serializes_with_migration_but_skips_import() {
    let fixture = Fixture::new();
    write(&fixture.old, "preferences.json", b"{}");
    let alternate = fixture.new.parent().unwrap().join("DATA");
    let gate = lock_override(&alternate, &fixture.new, &fixture.old)
        .unwrap()
        .unwrap();
    assert_eq!(
        prepare(&fixture.new, &fixture.old).err().unwrap().kind(),
        ErrorKind::AlreadyExists
    );
    assert!(!flowy_core::fs::exists(&fixture.new).unwrap_or(false));
    assert!(InstanceLock::acquire(&fixture.old).is_ok());
    drop(gate);

    let guard = prepare(&fixture.new, &fixture.old).unwrap().unwrap();
    assert!(
        InstanceLock::acquire_file(
            &fixture.new.parent().unwrap().join("data-migration.lock")
        )
        .is_err()
    );
    let instance = InstanceLock::acquire(&fixture.new).unwrap();
    drop(guard);
    assert!(InstanceLock::acquire(&fixture.new).is_err());
    drop(instance);
}

#[test]
fn verbatim_override_shares_the_gate_when_the_new_parent_is_missing() {
    let fixture = Fixture::new();
    let alternate = fs::canonicalize(&fixture.temp.0)
        .unwrap()
        .join("FlowyStudio")
        .join("data");
    assert!(
        !flowy_core::fs::exists(fixture.new.parent().unwrap()).unwrap_or(false)
    );
    let gate = lock_override(&alternate, &fixture.new, &fixture.old)
        .unwrap()
        .unwrap();
    assert_eq!(
        prepare(&fixture.new, &fixture.old).err().unwrap().kind(),
        ErrorKind::AlreadyExists
    );
    drop(gate);
}

#[test]
fn typed_invalid_tail_does_not_quarantine_a_live_receipt_after_the_next_append()
{
    let fixture = Fixture::new();
    let old_queue = AcceptanceQueue::new(&fixture.old);
    let receipt = old_queue.accept(None, "fixture", 1).unwrap();
    let taken = old_queue.take(&receipt.id, "before", 2, 10).unwrap();
    assert!(taken.is_some());
    let path = "acceptance/journal.jsonl";
    let legacy_tail = br#"{"event":"taken"}"#;
    write(&fixture.old, path, legacy_tail);
    drop(prepare(&fixture.new, &fixture.old).unwrap());
    assert!(flowy_core::fs::is_file(fixture.new.join("runtime.sqlite")));
    let queue = AcceptanceQueue::new(&fixture.new);
    let migrated = queue.active().unwrap();
    assert_eq!(migrated.len(), 1);
    assert_eq!(migrated.first(), taken.as_ref());
    assert!(!migrated[0].quarantined);
    assert_eq!(queue.get(&receipt.id).unwrap(), taken);
    let next = queue.accept(None, "next", 100).unwrap();
    assert_eq!(queue.get(&next.id).unwrap(), Some(next));
    assert_eq!(queue.get(&receipt.id).unwrap(), taken);
    let retaken = queue.take(&receipt.id, "after", 101, 10).unwrap();
    assert!(retaken.is_some());
    assert_eq!(queue.get(&receipt.id).unwrap(), retaken);
    assert!(!retaken.unwrap().quarantined);
    assert_eq!(fs::read(fixture.new.join(path)).unwrap(), legacy_tail);
    assert_eq!(fs::read(fixture.old.join(path)).unwrap(), legacy_tail);
}

#[test]
fn refuses_unowned_nonempty_staging_directories() {
    let fixture = Fixture::new();
    let stage = fixture.new.parent().unwrap().join(STAGING);
    write(&stage, "untouched.txt", b"unrecognized data");
    write(&fixture.old, "preferences.json", b"{}");
    assert!(prepare(&fixture.new, &fixture.old).is_err());
    assert_eq!(
        fs::read(stage.join("untouched.txt")).unwrap(),
        b"unrecognized data"
    );
    assert!(InstanceLock::acquire(&fixture.old).is_ok());
}

#[test]
fn reconciles_cleanup_if_activation_completed_before_restart() {
    let fixture = Fixture::new();
    let parent = fixture.new.parent().unwrap();
    write(&fixture.new, MARKER, VERSION);
    begin_cutover(parent).unwrap();
    let stage = parent.join(STAGING);
    write(&stage, STAGE_OWNER, VERSION);
    drop(prepare(&fixture.new, &fixture.old).unwrap());
    assert!(!flowy_core::fs::exists(&stage).unwrap_or(false));
    assert!(!flowy_core::fs::exists(parent.join(PENDING)).unwrap_or(false));
    assert_eq!(fs::read(fixture.new.join(MARKER)).unwrap(), VERSION);
}

#[test]
fn retains_the_effective_telemetry_opt_out() {
    let fixture = Fixture::new();
    write(
        &fixture.old,
        "preferences.json",
        br#"{"telemetry_opt_out":false}"#,
    );
    write(&fixture.old, "telemetry/telemetry_opt_out", b"1");
    write(&fixture.old, "telemetry/outbox.jsonl", b"{}");
    drop(prepare(&fixture.new, &fixture.old).unwrap());
    assert!(
        Telemetry::open(TelemetryConfig {
            data_dir: fixture.new.clone(),
            opt_out: false,
        })
        .is_opted_out()
    );
    assert!(
        !flowy_core::fs::exists(fixture.new.join("telemetry/outbox.jsonl"))
            .unwrap_or(false)
    );
}

#[test]
fn preserves_legacy_turn_trace_and_seeds_session_from_history() {
    let fixture = Fixture::new();
    let session = SessionRecord {
        id: "session-11".into(),
        title: "original".into(),
        ..SessionRecord::default()
    };
    write(
        &fixture.old,
        "sessions/history.json",
        &serde_json::to_vec(&json!({"sessions": [session]})).unwrap(),
    );
    let path = "sessions/session-11.jsonl";
    let trace = br#"{"seq":0,"time":1,"type":"turn-start","turn":1}
{"seq":1,"time":2,"type":"turn-end","turn":1}
"#;
    write(&fixture.old, path, trace);
    prepare(&fixture.new, &fixture.old).unwrap();
    assert_eq!(fs::read(fixture.old.join(path)).unwrap(), trace);
    assert_eq!(
        fs::read(fixture.new.join(format!("{path}.legacy-trace.bak"))).unwrap(),
        trace
    );
    let index = SessionIndex::load(&fixture.new).unwrap();
    assert_eq!(index.get("session-11"), Some(&session));
}

#[test]
fn refuses_mixed_turn_trace_and_session_operations() {
    let fixture = Fixture::new();
    let session = SessionRecord {
        id: "session-11".into(),
        ..SessionRecord::default()
    };
    write(
        &fixture.old,
        "sessions/history.json",
        &serde_json::to_vec(&json!({"sessions": [session]})).unwrap(),
    );
    write(
        &fixture.old,
        "sessions/session-11.jsonl",
        br#"{"seq":0,"time":1,"type":"turn-start"}
{"seq":1,"time":2,"type":"turn-end","op":"unknown"}
"#,
    );
    assert!(prepare(&fixture.new, &fixture.old).is_err());
    assert!(!flowy_core::fs::exists(&fixture.new).unwrap());
}

#[test]
fn uses_the_real_session_decoder_and_leaves_a_rebuildable_index() {
    let fixture = Fixture::new();
    write(
        &fixture.old,
        "sessions/history.json",
        br#"{"sessions":[{}]}"#,
    );
    assert_eq!(
        prepare(&fixture.new, &fixture.old).err().unwrap().kind(),
        ErrorKind::InvalidData
    );
    assert!(!flowy_core::fs::exists(fixture.new.join(MARKER)).unwrap_or(false));
    assert!(InstanceLock::acquire(&fixture.old).is_ok());

    write(&fixture.old, "sessions/history.json", b"{}");
    write(&fixture.old, "sessions/index.json", b"{");
    drop(prepare(&fixture.new, &fixture.old).unwrap());
    assert_eq!(
        SessionIndex::load(&fixture.new).unwrap().sessions,
        Vec::<SessionRecord>::new()
    );
    // The ordinary desktop boot quarantines and rebuilds this derived file.
    assert_eq!(
        fs::read(fixture.new.join("sessions/index.json")).unwrap(),
        b"{"
    );
}

struct JunctionGuard(PathBuf);

impl Drop for JunctionGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

struct ReadonlyReset(PathBuf);

impl Drop for ReadonlyReset {
    #[expect(
        clippy::permissions_set_readonly_false,
        reason = "Windows test fixtures must clear readonly locks before cleanup"
    )]
    fn drop(&mut self) {
        if let Ok(meta) = fs::metadata(&self.0) {
            let mut perms = meta.permissions();
            if perms.readonly() {
                perms.set_readonly(false);
                let _ = fs::set_permissions(&self.0, perms);
            }
        }
    }
}

fn create_junction(link: &Path, target: &Path) -> JunctionGuard {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let link_win = link.to_string_lossy().replace('/', "\\");
    let target_win = target.to_string_lossy().replace('/', "\\");
    let output = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J", &link_win, &target_win])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "mklink /J {link_win} -> {target_win} failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    JunctionGuard(link.to_path_buf())
}

#[test]
fn migrates_through_ancestor_junction_and_rebases_logical_and_canonical_paths()
{
    let real_appdata = Stage::new(&std::env::temp_dir()).unwrap();
    let temp = Stage::new(&std::env::temp_dir()).unwrap();
    let real_data = real_appdata.0.join("Flowy/data");
    fs::create_dir_all(&real_data).unwrap();
    let _unlock = ReadonlyReset(real_data.join("instance.lock"));
    let _junction = create_junction(&temp.0.join("Flowy"), &real_appdata.0);

    let old = temp.0.join("Flowy/Flowy/data");
    let new = temp.0.join("FlowyStudio/data");
    let canonical_data =
        super::strip_verbatim_prefix(&fs::canonicalize(&real_data).unwrap());
    let logical_ws = old.join("sessions/workspaces/s-logical");
    let canonical_ws = canonical_data.join("sessions/workspaces/s-canonical");
    let verbatim_canonical_ws =
        PathBuf::from(format!(r"\\?\{}", canonical_ws.display()));
    let new_logical_ws = new.join("sessions/workspaces/s-logical");
    let new_canonical_ws = new.join("sessions/workspaces/s-canonical");
    let external = real_appdata.0.join("external-workspace/repo");
    let payload_sha = format!("{:x}", Sha256::digest(b"junction-payload"));

    SessionIndex {
        active: Some("s-logical".into()),
        sessions: vec![
            SessionRecord {
                id: "s-logical".into(),
                workspace: Some(SessionWorkspace {
                    root: logical_ws.clone(),
                }),
                scoped_target_lock: Some(ScopedFileEditLock {
                    rel_path: "report-a.md".into(),
                    expected_sha256: payload_sha.clone(),
                    workspace_root: logical_ws.clone(),
                    project_id: None,
                    card_id: None,
                    origin_message_id: None,
                }),
                ..SessionRecord::default()
            },
            SessionRecord {
                id: "s-canonical".into(),
                workspace: Some(SessionWorkspace {
                    root: canonical_ws.clone(),
                }),
                scoped_target_lock: Some(ScopedFileEditLock {
                    rel_path: "report-b.md".into(),
                    expected_sha256: payload_sha.clone(),
                    workspace_root: verbatim_canonical_ws,
                    project_id: None,
                    card_id: None,
                    origin_message_id: None,
                }),
                ..SessionRecord::default()
            },
            SessionRecord {
                id: "s-external".into(),
                workspace: Some(SessionWorkspace {
                    root: external.clone(),
                }),
                ..SessionRecord::default()
            },
        ],
        ..SessionIndex::default()
    }
    .save(&real_data)
    .unwrap();

    write(
        &real_data,
        "sessions/index.json",
        &serde_json::to_vec(&json!({
            "active": "s-logical",
            "sessions": [
                {
                    "id": "s-logical",
                    "title": "Logical",
                    "updated_at": 1,
                    "workspace": { "project_id": "", "root": logical_ws },
                    "session_workspace": { "root": logical_ws }
                },
                {
                    "id": "s-canonical",
                    "title": "Canonical",
                    "updated_at": 2,
                    "workspace": { "project_id": "", "root": canonical_ws },
                    "session_workspace": { "root": canonical_ws }
                },
                {
                    "id": "s-external",
                    "title": "External",
                    "updated_at": 3,
                    "workspace": { "project_id": "", "root": external }
                }
            ]
        }))
        .unwrap(),
    );

    write(
        &real_data,
        "sessions/workspaces/s-logical/report-a.md",
        b"junction-payload",
    );
    write(
        &real_data,
        "sessions/workspaces/s-canonical/report-b.md",
        b"junction-payload",
    );
    write(&real_data, "preferences.json", br#"{"theme":"dark"}"#);
    write(&real_data, "profile.json", br#"{"version":1}"#);
    let auth = Session {
        access_token: "junction-token".into(),
        email: "junction@example.test".into(),
        display_name: "Junction User".into(),
        user_id: Some(7),
    };
    SessionStore::new(real_data.clone()).save(&auth).unwrap();
    write(&real_data, "telemetry/telemetry_opt_out", b"1");
    write(
        &real_data,
        "artifacts/items/art-j1/manifest.json",
        &serde_json::to_vec(&json!({
            "publication_state": "committed",
            "payload_relative_path": "items/art-j1/payload",
            "receipt": { "sha256": payload_sha }
        }))
        .unwrap(),
    );
    write(
        &real_data,
        "artifacts/items/art-j1/payload",
        b"junction-payload",
    );

    let delivery = DeliveryStore::new(real_data.join("delivery"));
    let report_logical = delivery
        .record_report_bytes(
            &logical_ws.join("report-a.md"),
            b"junction-payload",
            vec![],
            10,
        )
        .unwrap();
    let report_canonical = delivery
        .record_report_bytes(
            &canonical_ws.join("report-b.md"),
            b"junction-payload",
            vec![],
            20,
        )
        .unwrap();
    let report_external = delivery
        .record_report_bytes(
            &external.join("outside.md"),
            b"outside",
            vec![],
            30,
        )
        .unwrap();

    drop(prepare(&new, &old).unwrap());
    assert!(flowy_core::fs::is_file(new.join(MARKER)));

    let history = SessionIndex::load(&new).unwrap();
    let logical_rec = history.get("s-logical").unwrap();
    let canonical_rec = history.get("s-canonical").unwrap();
    let external_rec = history.get("s-external").unwrap();
    assert_eq!(logical_rec.workspace.as_ref().unwrap().root, new_logical_ws);
    assert_eq!(
        logical_rec
            .scoped_target_lock
            .as_ref()
            .unwrap()
            .workspace_root,
        new_logical_ws
    );
    assert_eq!(
        canonical_rec.workspace.as_ref().unwrap().root,
        new_canonical_ws
    );
    assert_eq!(
        canonical_rec
            .scoped_target_lock
            .as_ref()
            .unwrap()
            .workspace_root,
        new_canonical_ws
    );
    assert_eq!(external_rec.workspace.as_ref().unwrap().root, external);

    flowy_agent::validate_session_index(&new).unwrap();
    let projected: serde_json::Value = serde_json::from_slice(
        &fs::read(new.join("sessions/index.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        projected["sessions"][0]["workspace"]["root"].as_str(),
        Some(new_logical_ws.to_string_lossy().as_ref())
    );
    assert_eq!(
        projected["sessions"][0]["session_workspace"]["root"].as_str(),
        Some(new_logical_ws.to_string_lossy().as_ref())
    );
    assert_eq!(
        projected["sessions"][1]["workspace"]["root"].as_str(),
        Some(new_canonical_ws.to_string_lossy().as_ref())
    );
    assert_eq!(
        projected["sessions"][1]["session_workspace"]["root"].as_str(),
        Some(new_canonical_ws.to_string_lossy().as_ref())
    );
    assert_eq!(
        projected["sessions"][2]["workspace"]["root"].as_str(),
        Some(external.to_string_lossy().as_ref())
    );

    let migrated_delivery = DeliveryStore::new(new.join("delivery"));
    assert_eq!(
        migrated_delivery
            .latest_report(&new_logical_ws.join("report-a.md"))
            .unwrap()
            .unwrap()
            .id,
        report_logical.id
    );
    assert_eq!(
        migrated_delivery
            .latest_report(&new_canonical_ws.join("report-b.md"))
            .unwrap()
            .unwrap()
            .id,
        report_canonical.id
    );
    assert_eq!(
        migrated_delivery
            .latest_report(&external.join("outside.md"))
            .unwrap()
            .unwrap()
            .id,
        report_external.id
    );

    let events_text =
        fs::read_to_string(new.join("delivery/events.jsonl")).unwrap();
    let event_paths: Vec<String> = events_text
        .lines()
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line).unwrap()
                ["artifact_path"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(
        event_paths,
        vec![
            new_logical_ws
                .join("report-a.md")
                .to_string_lossy()
                .into_owned(),
            new_canonical_ws
                .join("report-b.md")
                .to_string_lossy()
                .into_owned(),
            external.join("outside.md").to_string_lossy().into_owned(),
        ]
    );

    assert_eq!(SessionStore::new(new.clone()).load(), Some(auth));
    assert_eq!(
        fs::read(new.join("preferences.json")).unwrap(),
        br#"{"theme":"dark"}"#
    );
    assert_eq!(
        fs::read(new.join("profile.json")).unwrap(),
        br#"{"version":1}"#
    );
    assert_eq!(
        fs::read(new.join("artifacts/items/art-j1/payload")).unwrap(),
        b"junction-payload"
    );
    assert!(
        Telemetry::open(TelemetryConfig {
            data_dir: new.clone(),
            opt_out: false,
        })
        .is_opted_out()
    );

    assert_eq!(
        InstanceLock::acquire(&real_data).err().unwrap().kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        InstanceLock::acquire(&old).err().unwrap().kind(),
        ErrorKind::PermissionDenied
    );

    // Second prepare() must be idempotent and leave post-migration changes intact.
    write(&new, "preferences.json", br#"{"theme":"light"}"#);
    assert!(prepare(&new, &old).unwrap().is_none());
    assert_eq!(
        fs::read(new.join("preferences.json")).unwrap(),
        br#"{"theme":"light"}"#
    );
}

#[test]
fn migrates_when_legacy_data_leaf_itself_is_a_chained_junction() {
    let external = Stage::new(&std::env::temp_dir()).unwrap();
    let temp = Stage::new(&std::env::temp_dir()).unwrap();
    let real_data = external.0.join("real-data");
    fs::create_dir_all(&real_data).unwrap();
    let _unlock = ReadonlyReset(real_data.join("instance.lock"));
    let hop = external.0.join("hop-link");
    let _hop_guard = create_junction(&hop, &real_data);
    let old = temp.0.join("Flowy/Flowy/data");
    let _data_guard = create_junction(&old, &hop);
    let new = temp.0.join("FlowyStudio/data");

    let canonical_ws =
        super::strip_verbatim_prefix(&fs::canonicalize(&real_data).unwrap())
            .join("sessions/workspaces/s-leaf");
    let logical_ws = old.join("sessions/workspaces/s-leaf-2");
    SessionIndex {
        active: Some("s-leaf".into()),
        sessions: vec![
            SessionRecord {
                id: "s-leaf".into(),
                workspace: Some(SessionWorkspace { root: canonical_ws }),
                ..SessionRecord::default()
            },
            SessionRecord {
                id: "s-leaf-2".into(),
                workspace: Some(SessionWorkspace { root: logical_ws }),
                ..SessionRecord::default()
            },
        ],
        ..SessionIndex::default()
    }
    .save(&real_data)
    .unwrap();
    write(&real_data, "preferences.json", br#"{"theme":"system"}"#);

    drop(prepare(&new, &old).unwrap());
    let index = SessionIndex::load(&new).unwrap();
    assert_eq!(
        index.sessions[0].workspace.as_ref().unwrap().root,
        new.join("sessions/workspaces/s-leaf")
    );
    assert_eq!(
        index.sessions[1].workspace.as_ref().unwrap().root,
        new.join("sessions/workspaces/s-leaf-2")
    );
    assert_eq!(
        InstanceLock::acquire(&real_data).err().unwrap().kind(),
        ErrorKind::PermissionDenied
    );
}

#[test]
fn rejects_junctions_inside_legacy_data_directory() {
    let real_appdata = Stage::new(&std::env::temp_dir()).unwrap();
    let escape = Stage::new(&std::env::temp_dir()).unwrap();
    let temp = Stage::new(&std::env::temp_dir()).unwrap();
    let real_data = real_appdata.0.join("Flowy/data");
    fs::create_dir_all(&real_data).unwrap();
    write(&escape.0, "secret.txt", b"outside");
    let _junction_root =
        create_junction(&temp.0.join("Flowy"), &real_appdata.0);

    let old = temp.0.join("Flowy/Flowy/data");
    let new = temp.0.join("FlowyStudio/data");

    // Case 1: internal junction under `sessions/` (also hits `has_state`).
    let sessions_link = real_data.join("sessions/link-out");
    let sessions_guard = create_junction(&sessions_link, &escape.0);
    let error = prepare(&new, &old).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.to_string().contains("reparse point"));
    assert!(!flowy_core::fs::exists(&new).unwrap_or(false));
    assert!(InstanceLock::acquire(&real_data).is_ok());
    drop(sessions_guard);

    // Case 2: `preferences.json` makes `has_state` return early; `copy_contents`
    // must still reject a junction inside `artifacts/`.
    write(&real_data, "preferences.json", b"{}");
    let artifacts_link = real_data.join("artifacts/link-out");
    let _artifacts_guard = create_junction(&artifacts_link, &escape.0);
    let error = prepare(&new, &old).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.to_string().contains("reparse point"));
    assert!(!flowy_core::fs::exists(&new).unwrap_or(false));
    assert!(InstanceLock::acquire(&real_data).is_ok());
}

#[test]
fn rejects_target_or_target_parent_being_a_junction() {
    let escape = Stage::new(&std::env::temp_dir()).unwrap();

    // Case 1: target parent `%APPDATA%\FlowyStudio` is a Junction.
    let fixture = Fixture::new();
    write(&fixture.old, "preferences.json", b"{}");
    let parent = fixture.new.parent().unwrap();
    let parent_guard = create_junction(parent, &escape.0);
    let error = prepare(&fixture.new, &fixture.old).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.to_string().contains("reparse point"));
    assert_eq!(
        lock_override(&fixture.new, &fixture.new, &fixture.old)
            .err()
            .unwrap()
            .kind(),
        ErrorKind::InvalidData
    );
    drop(parent_guard);

    // Case 2: target `%APPDATA%\FlowyStudio\data` is a Junction.
    let fixture2 = Fixture::new();
    write(&fixture2.old, "preferences.json", b"{}");
    let target_guard = create_junction(&fixture2.new, &escape.0);
    let error = prepare(&fixture2.new, &fixture2.old).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.to_string().contains("reparse point"));
    assert_eq!(
        lock_override(&fixture2.new, &fixture2.new, &fixture2.old)
            .err()
            .unwrap()
            .kind(),
        ErrorKind::InvalidData
    );
    drop(target_guard);

    // Case 3: staging directory `%APPDATA%\FlowyStudio\.flowystudio-migration-stage` is a Junction.
    let fixture3 = Fixture::new();
    write(&fixture3.old, "preferences.json", b"{}");
    write(&escape.0, "keep.txt", b"precious");
    let staging = fixture3.new.parent().unwrap().join(STAGING);
    let _stage_guard = create_junction(&staging, &escape.0);
    let error = prepare(&fixture3.new, &fixture3.old).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.to_string().contains("reparse point"));
    assert_eq!(fs::read(escape.0.join("keep.txt")).unwrap(), b"precious");
}

#[test]
fn rejects_legacy_junction_cycles_overlaps_and_dangling_targets() {
    // Case 1: `Flowy` junction points directly to `FlowyStudio` (parent).
    {
        let temp = Stage::new(&std::env::temp_dir()).unwrap();
        let parent = temp.0.join("FlowyStudio");
        let new = parent.join("data");
        let old = temp.0.join("Flowy/Flowy/data");
        fs::create_dir_all(&parent).unwrap();
        let _guard = create_junction(&temp.0.join("Flowy"), &parent);
        let error = prepare(&new, &old).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(!flowy_core::fs::exists(new.join(MARKER)).unwrap_or(false));
    }

    // Case 2: `Flowy/Flowy/data` junction points directly to `FlowyStudio/data` (target).
    {
        let temp = Stage::new(&std::env::temp_dir()).unwrap();
        let new = temp.0.join("FlowyStudio/data");
        let old = temp.0.join("Flowy/Flowy/data");
        fs::create_dir_all(&new).unwrap();
        let _guard = create_junction(&old, &new);
        let error = prepare(&new, &old).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(!flowy_core::fs::exists(new.join(MARKER)).unwrap_or(false));
    }

    // Case 3: `Flowy/Flowy/data` junction points upward to `Flowy` (self-ancestor).
    {
        let temp = Stage::new(&std::env::temp_dir()).unwrap();
        let new = temp.0.join("FlowyStudio/data");
        let flowy = temp.0.join("Flowy");
        let old = flowy.join("Flowy/data");
        fs::create_dir_all(flowy.join("Flowy")).unwrap();
        let _guard = create_junction(&old, &flowy);
        let error = prepare(&new, &old).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(!flowy_core::fs::exists(new.join(MARKER)).unwrap_or(false));
    }

    // Case 4: mutual junction cycle (`Flowy -> peer`, `peer -> Flowy`).
    {
        let temp = Stage::new(&std::env::temp_dir()).unwrap();
        let new = temp.0.join("FlowyStudio/data");
        let flowy = temp.0.join("Flowy");
        let peer = temp.0.join("peer");
        let old = flowy.join("Flowy/data");
        // Make both link targets exist at construction time. Windows builds
        // differ in whether mklink accepts an absent target for a junction.
        fs::create_dir(&flowy).unwrap();
        let _peer_guard = create_junction(&peer, &flowy);
        let temporary_link = temp.0.join("cycle-entry");
        let _temporary_guard = create_junction(&temporary_link, &peer);
        fs::rename(&flowy, temp.0.join("original-flowy")).unwrap();
        fs::rename(&temporary_link, &flowy).unwrap();
        let _flowy_guard = JunctionGuard(flowy);
        let error = prepare(&new, &old).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(!flowy_core::fs::exists(new.join(MARKER)).unwrap_or(false));
    }

    // Case 5: dangling junction target fails closed instead of silently marking v2.
    {
        let temp = Stage::new(&std::env::temp_dir()).unwrap();
        let new = temp.0.join("FlowyStudio/data");
        let missing = temp.0.join("does-not-exist");
        let old = temp.0.join("Flowy/Flowy/data");
        fs::create_dir(&missing).unwrap();
        let _guard = create_junction(&temp.0.join("Flowy"), &missing);
        fs::rename(&missing, temp.0.join("formerly-present")).unwrap();
        let error = prepare(&new, &old).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(!flowy_core::fs::exists(new.join(MARKER)).unwrap_or(false));
    }
}

#[test]
fn lock_override_handles_junction_redirected_legacy_safely() {
    let real_appdata = Stage::new(&std::env::temp_dir()).unwrap();
    let temp = Stage::new(&std::env::temp_dir()).unwrap();
    let real_data = real_appdata.0.join("Flowy/data");
    fs::create_dir_all(&real_data).unwrap();
    let _unlock = ReadonlyReset(real_data.join("instance.lock"));
    let _junction = create_junction(&temp.0.join("Flowy"), &real_appdata.0);
    write(&real_data, "preferences.json", br#"{"theme":"dark"}"#);

    let old = temp.0.join("Flowy/Flowy/data");
    let new = temp.0.join("FlowyStudio/data");

    // Unsealed Junction legacy: override serializes with prepare() via the gate.
    let gate = lock_override(&new, &new, &old).unwrap().unwrap();
    assert_eq!(
        prepare(&new, &old).err().unwrap().kind(),
        ErrorKind::AlreadyExists
    );
    drop(gate);

    // Sealed Junction legacy (even without PENDING): override must block with WouldBlock.
    let legacy_lock = open_legacy(&real_data).unwrap();
    retire_legacy(&legacy_lock).unwrap();
    drop(legacy_lock);
    assert_eq!(
        lock_override(&new, &new, &old).err().unwrap().kind(),
        ErrorKind::WouldBlock
    );

    // Starting with the default root still resumes and completes migration.
    drop(prepare(&new, &old).unwrap());
    assert!(flowy_core::fs::is_file(new.join(MARKER)));
    assert!(lock_override(&new, &new, &old).unwrap().is_none());
}

#[test]
fn reparse_tag_classification_and_junction_target_validation() {
    assert_eq!(
        classify_reparse_tag(FILE_ATTRIBUTE_DIRECTORY, 0),
        ReparseKind::None
    );
    assert_eq!(
        classify_reparse_tag(
            FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT,
            IO_REPARSE_TAG_MOUNT_POINT,
        ),
        ReparseKind::MountPoint
    );
    for disallowed in [0, 0xA000_000C, 0xA000_001D, IO_REPARSE_TAG_APPEXECLINK]
    {
        assert_eq!(
            classify_reparse_tag(FILE_ATTRIBUTE_REPARSE_POINT, disallowed),
            ReparseKind::Disallowed,
            "expected disallowed for tag {disallowed:#x}"
        );
    }
    for non_surrogate in [0x9000_001A, 0x9000_101A, 0x8000_0017, 0x8000_0013] {
        assert_eq!(
            classify_reparse_tag(FILE_ATTRIBUTE_REPARSE_POINT, non_surrogate),
            ReparseKind::NonSurrogate,
            "expected non-surrogate for tag {non_surrogate:#x}"
        );
    }

    for good in [
        r"D:\storage\flowy-appdata",
        r"\??\D:\storage\flowy-appdata",
        r"\??\Global\D:\storage\flowy-appdata",
        r"\\?\D:\storage\flowy-appdata",
    ] {
        assert_eq!(
            validate_junction_target(Path::new(good)).unwrap(),
            PathBuf::from(r"D:\storage\flowy-appdata"),
            "expected valid local junction target for {good}"
        );
    }
    for bad in [
        "",
        r"\??\UNC\attacker\share",
        r"\\?\UNC\attacker\share",
        r"\??\Global\UNC\example\share",
        r"\\attacker\share",
        r"\\.\PIPE\flowy",
        r"\??\PIPE\flowy",
        r"\??\Volume{12345678-1234-1234-1234-1234567890ab}\",
        r"\\?\GLOBALROOT\Device\HarddiskVolume1\flowy",
        r"D:relative",
        r"relative\path",
        r"D:\storage\..\escape",
        r"D:\storage\CON\flowy",
    ] {
        assert!(
            validate_junction_target(Path::new(bad)).is_err(),
            "expected junction target rejection for {bad}"
        );
    }
}

#[test]
fn pinned_migration_source_checks_identity_before_copying() {
    let fixture = Fixture::new();
    let file = fixture.old.join("source.txt");
    let other = fixture.old.join("other.txt");
    let output = fixture.temp.0.join("copied.txt");
    fs::write(&file, b"original").unwrap();
    fs::write(&other, b"other").unwrap();
    let handle = super::open_reparse_probe(&file, false).unwrap().unwrap();
    assert!(fs::rename(&file, fixture.old.join("moved.txt")).is_err());
    assert!(
        super::copy_file(&other, &output, &handle, super::ReparseKind::None)
            .is_err()
    );
    assert!(!flowy_core::fs::exists(&output).unwrap_or(false));
    super::copy_file(&file, &output, &handle, super::ReparseKind::None)
        .unwrap();
    assert_eq!(fs::read(&output).unwrap(), b"original");
}

#[test]
fn junction_canonical_path_must_remain_a_local_disk_path() {
    assert!(
        super::ensure_local_disk_path(Path::new(r"C:\profiles\data")).is_ok()
    );
    for path in [r"\\server\share\data", r"\\.\C:\data", r"C:data"] {
        assert!(
            super::ensure_local_disk_path(Path::new(path)).is_err(),
            "{path}"
        );
    }
}

#[test]
fn rejects_junction_chains_exceeding_max_hops() {
    let chain = Stage::new(&std::env::temp_dir()).unwrap();
    let temp = Stage::new(&std::env::temp_dir()).unwrap();
    let real_data = chain.0.join("real-data");
    fs::create_dir_all(&real_data).unwrap();
    write(&real_data, "preferences.json", br#"{"theme":"dark"}"#);

    let mut guards = Vec::new();
    let mut target = real_data;
    for hop in 0..super::MAX_JUNCTION_HOPS {
        let link = chain.0.join(format!("hop-{hop}"));
        guards.push(create_junction(&link, &target));
        target = link;
    }
    let old = temp.0.join("Flowy/Flowy/data");
    let new = temp.0.join("FlowyStudio/data");
    guards.push(create_junction(&old, &target));
    assert_eq!(guards.len(), super::MAX_JUNCTION_HOPS + 1);

    let error = prepare(&new, &old).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.to_string().contains("too many junction redirects"));
    assert!(!flowy_core::fs::exists(new.join(MARKER)).unwrap_or(false));
}

#[test]
fn migrates_through_non_cyclic_diamond_junctions() {
    let external = Stage::new(&std::env::temp_dir()).unwrap();
    let temp = Stage::new(&std::env::temp_dir()).unwrap();
    let real_store = external.0.join("real-store");
    let real_inner = real_store.join("inner");
    let real_data = real_inner.join("data");
    fs::create_dir_all(&real_data).unwrap();
    let _unlock = ReadonlyReset(real_data.join("instance.lock"));
    write(&real_data, "preferences.json", br#"{"theme":"diamond"}"#);

    // Traverse `shared` twice along two distinct path components without a cycle:
    // `temp/Flowy -> shared -> real-store`, then
    // `real-store/Flowy -> shared/inner -> real-store/inner`.
    let shared = external.0.join("shared");
    let _shared_guard = create_junction(&shared, &real_store);
    let _inner_guard =
        create_junction(&real_store.join("Flowy"), &shared.join("inner"));
    let _root_guard = create_junction(&temp.0.join("Flowy"), &shared);

    let old = temp.0.join("Flowy/Flowy/data");
    let new = temp.0.join("FlowyStudio/data");
    drop(prepare(&new, &old).unwrap());
    assert!(flowy_core::fs::is_file(new.join(MARKER)));
    assert_eq!(
        fs::read(new.join("preferences.json")).unwrap(),
        br#"{"theme":"diamond"}"#
    );
    assert_eq!(
        InstanceLock::acquire(&real_data).err().unwrap().kind(),
        ErrorKind::PermissionDenied
    );
}

#[test]
fn records_relocate_prefers_longest_prefix_and_matches_unicode_case() {
    let stage = Stage::new(&std::env::temp_dir()).unwrap();
    let short_root = Path::new(r"D:\Üser\appdata");
    let long_root = Path::new(r"\\?\D:\Üser\appdata\Flowy\data");
    let new_root =
        Path::new(r"C:\Users\alice\AppData\Roaming\FlowyStudio\data");

    SessionIndex {
        active: Some("s-longest".into()),
        sessions: vec![
            SessionRecord {
                id: "s-longest".into(),
                workspace: Some(SessionWorkspace {
                    root: PathBuf::from(
                        r"d:\üser\APPDATA\flowy\DATA\sessions\workspaces\s-longest",
                    ),
                }),
                ..SessionRecord::default()
            },
            SessionRecord {
                id: "s-short".into(),
                workspace: Some(SessionWorkspace {
                    root: PathBuf::from(
                        r"D:\üser\appdata\sessions\workspaces\s-short",
                    ),
                }),
                ..SessionRecord::default()
            },
        ],
        ..SessionIndex::default()
    }
    .save(&stage.0)
    .unwrap();

    // Pass shorter prefix before longer prefix; `relocate_and_validate` must
    // sort descending by normalized component count so `long_root` wins.
    super::records::relocate_and_validate(
        &stage.0,
        &[short_root, long_root],
        new_root,
    )
    .unwrap();

    let index = SessionIndex::load(&stage.0).unwrap();
    assert_eq!(
        index.sessions[0].workspace.as_ref().unwrap().root,
        new_root.join(r"sessions\workspaces\s-longest")
    );
    assert_eq!(
        index.sessions[1].workspace.as_ref().unwrap().root,
        new_root.join(r"sessions\workspaces\s-short")
    );
}

#[test]
fn migrates_legacy_history_archived_jsonl_and_validates_runtime_sqlite() {
    let fixture = Fixture::new();
    let old_ws_active = fixture.old.join("sessions/workspaces/s-active");
    let old_ws_archived = fixture.old.join("sessions/workspaces/s-archived");
    let new_ws_active = fixture.new.join("sessions/workspaces/s-active");
    let new_ws_archived = fixture.new.join("sessions/workspaces/s-archived");

    // Seed pre-W1B monolithic legacy `sessions/history.json` containing both
    // an active session (with last_stop_handoff.modified_files) and an archived session.
    let legacy_index = SessionIndex {
        active: Some("s-active".into()),
        sessions: vec![
            SessionRecord {
                id: "s-active".into(),
                workspace: Some(SessionWorkspace {
                    root: old_ws_active.clone(),
                }),
                last_stop_handoff: Some(
                    flowy_agent_core::StopHandoffManifest {
                        modified_files: vec![
                            old_ws_active
                                .join("out.md")
                                .to_string_lossy()
                                .into_owned(),
                        ],
                        ..flowy_agent_core::StopHandoffManifest::default()
                    },
                ),
                ..SessionRecord::default()
            },
            SessionRecord {
                id: "s-archived".into(),
                archived: true,
                workspace: Some(SessionWorkspace {
                    root: old_ws_archived.clone(),
                }),
                scoped_target_lock: Some(ScopedFileEditLock {
                    rel_path: "done.md".into(),
                    expected_sha256: "abc".into(),
                    workspace_root: old_ws_archived,
                    project_id: None,
                    card_id: None,
                    origin_message_id: None,
                }),
                ..SessionRecord::default()
            },
        ],
        ..SessionIndex::default()
    };
    write(
        &fixture.old,
        "sessions/history.json",
        &serde_json::to_vec(&legacy_index).unwrap(),
    );

    // Seed a corrupt runtime.sqlite first -> prepare MUST fail closed!
    write(
        &fixture.old,
        "runtime.sqlite",
        b"not a valid sqlite database",
    );
    assert_eq!(
        prepare(&fixture.new, &fixture.old).err().unwrap().kind(),
        ErrorKind::InvalidData
    );
    assert!(!flowy_core::fs::exists(&fixture.new).unwrap_or(false));

    // Replace with a genuine uncheckpointed WAL-mode runtime.sqlite + `-wal`
    // (copied without `-shm` while a reader holds a snapshot) -> prepare MUST
    // recover the WAL sidecar cleanly and preserve the WAL-only row!
    fs::remove_file(fixture.old.join("runtime.sqlite")).unwrap();
    let wal_src_dir = fixture.temp.0.join("wal-seed");
    fs::create_dir_all(&wal_src_dir).unwrap();
    let wal_src_db = wal_src_dir.join("runtime.sqlite");
    {
        let writer = open_test_sqlite(&wal_src_db);
        writer
            .execute_batch(
                "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
                 CREATE TABLE meta(id INTEGER PRIMARY KEY, val TEXT);
                 INSERT INTO meta VALUES (1, 'base');
                 PRAGMA wal_checkpoint(TRUNCATE);",
            )
            .unwrap();
        let reader = open_test_sqlite(&wal_src_db);
        reader
            .execute_batch("BEGIN TRANSACTION; SELECT COUNT(*) FROM meta;")
            .unwrap();
        writer
            .execute(
                "INSERT INTO meta VALUES (2, 'wal-only-uncheckpointed')",
                [],
            )
            .unwrap();
        let wal_sidecar = wal_src_dir.join("runtime.sqlite-wal");
        assert!(
            fs::metadata(&wal_sidecar).unwrap().len() > 0,
            "seed fixture must contain genuine uncheckpointed WAL frames"
        );
        fs::copy(&wal_src_db, fixture.old.join("runtime.sqlite")).unwrap();
        fs::copy(&wal_sidecar, fixture.old.join("runtime.sqlite-wal")).unwrap();
        drop(reader);
        drop(writer);
    }

    drop(prepare(&fixture.new, &fixture.old).unwrap());
    let migrated_db = open_test_sqlite(fixture.new.join("runtime.sqlite"));
    let recovered_val: String = migrated_db
        .query_row("SELECT val FROM meta WHERE id = 2", [], |row| row.get(0))
        .unwrap();
    assert_eq!(recovered_val, "wal-only-uncheckpointed");
    drop(migrated_db);
    let migrated = SessionIndex::load(&fixture.new).unwrap();
    let active = migrated.get("s-active").expect("active session migrated");
    assert_eq!(active.workspace.as_ref().unwrap().root, new_ws_active);
    assert_eq!(
        active.last_stop_handoff.as_ref().unwrap().modified_files,
        vec![new_ws_active.join("out.md").to_string_lossy().into_owned()]
    );
    let archived = migrated
        .get("s-archived")
        .expect("archived session migrated");
    assert!(archived.archived);
    assert_eq!(archived.workspace.as_ref().unwrap().root, new_ws_archived);
    assert_eq!(
        archived.scoped_target_lock.as_ref().unwrap().workspace_root,
        new_ws_archived
    );
}

fn open_test_sqlite(path: impl AsRef<Path>) -> rusqlite::Connection {
    let open_path =
        flowy_core::persistence::windows_extended_path(path.as_ref());
    #[expect(
        clippy::disallowed_methods,
        reason = "migration test fixture normalizes SQLite path via windows_extended_path"
    )]
    rusqlite::Connection::open(open_path).unwrap()
}

#[test]
fn review_r14_rejects_corrupt_partitioned_automation_stores() {
    for key in ["0123456789abcdef", "unassigned", "signed-out"] {
        let fixture = Fixture::new();
        let file = format!("automation/{key}/automations.sqlite3");
        write(&fixture.old, &file, b"not SQLite");
        assert_eq!(
            prepare(&fixture.new, &fixture.old)
                .err()
                .map(|error| error.kind()),
            Some(ErrorKind::InvalidData),
            "corrupt partition: {key}"
        );
        assert!(!flowy_core::fs::exists(fixture.new.join(MARKER)).unwrap());
        assert_eq!(fs::read(fixture.old.join(file)).unwrap(), b"not SQLite");
    }
}

#[test]
fn review_r14_recovers_partition_wal_and_rejects_orphan_sidecars() {
    let fixture = Fixture::new();
    let dir = "automation/0123456789abcdef";
    let old = fixture.old.join(dir);
    fs::create_dir_all(&old).unwrap();
    let database = "automations.sqlite3";
    let wal = "automations.sqlite3-wal";
    let seed = fixture.temp.0.join(database);
    drop(flowy_automation::AutomationStore::open(&seed).unwrap());
    let writer = open_test_sqlite(&seed);
    writer
        .execute_batch(
            "PRAGMA journal_mode = WAL;
         PRAGMA wal_autocheckpoint = 0;
         PRAGMA wal_checkpoint(TRUNCATE);
         INSERT INTO runs(run_id,automation_id,status,created_at_ms) VALUES ('wal-only','test','running',1);",
        )
        .unwrap();
    let run = flowy_automation::Run::started(
        flowy_automation::AutomationId::generate(),
        2,
    );
    writer.execute("INSERT INTO runs(run_id,automation_id,status,created_at_ms,started_at_ms) VALUES (?1,?2,'running',2,2)",[run.id.to_string(),run.automation_id.to_string()]).unwrap();
    fs::copy(fixture.temp.0.join(wal), old.join(wal)).unwrap();
    assert!(fs::metadata(old.join(wal)).unwrap().len() > 0);
    assert_eq!(
        prepare(&fixture.new, &fixture.old)
            .err()
            .map(|error| error.kind()),
        Some(ErrorKind::InvalidData),
    );
    assert!(!flowy_core::fs::exists(fixture.new.join(MARKER)).unwrap());
    fs::copy(&seed, old.join(database)).unwrap();
    drop(writer);
    drop(prepare(&fixture.new, &fixture.old).unwrap());
    let migrated = open_test_sqlite(fixture.new.join(dir).join(database));
    let id: String = migrated
        .query_row("SELECT run_id FROM runs ORDER BY id", [], |row| row.get(0))
        .unwrap();
    assert_eq!(id, "wal-only");
    drop(migrated);
    let store = flowy_automation::AutomationStore::open(
        &fixture.new.join(dir).join(database),
    )
    .unwrap();
    assert_eq!(store.run(run.id).unwrap(), Some(run));
}

#[test]
fn review_r24_rejects_invalid_partition_schema_before_migration_marker() {
    for version in [0, 4] {
        let fixture = Fixture::new();
        let dir = fixture.old.join("automation/0123456789abcdef");
        fs::create_dir_all(&dir).unwrap();
        let db = open_test_sqlite(dir.join("automations.sqlite3"));
        db.execute_batch("CREATE TABLE runs(run_id TEXT); INSERT INTO runs VALUES ('wal-only');").unwrap();
        db.pragma_update(None, "user_version", version).unwrap();
        drop(db);
        assert_eq!(
            prepare(&fixture.new, &fixture.old).err().map(|e| e.kind()),
            Some(ErrorKind::InvalidData)
        );
        assert!(!flowy_core::fs::exists(fixture.new.join(MARKER)).unwrap());
    }
}
