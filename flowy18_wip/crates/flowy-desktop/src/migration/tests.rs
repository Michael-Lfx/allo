use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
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
    InstanceLock, MARKER, PENDING, STAGE_OWNER, STAGING, Stage, VERSION,
    VERSION_1, begin_cutover, lock_override, open_legacy, prepare,
    retire_legacy,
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

impl Drop for Fixture {
    #[allow(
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
                    dispatch_receipt_id: None,
                }],
                pending_cards: vec![PendingCard::Disambiguation {
                    card_id: "choice-1".into(),
                    created_at_ms: 1,
                    prompt: "Choose a report".into(),
                    impact_boundary: String::new(),
                    options: vec![],
                    allow_multi: false,
                    dispatch_receipt_id: None,
                }],
                scoped_target_lock: Some(ScopedFileEditLock {
                    rel_path: "report.md".into(),
                    expected_sha256: format!("{:x}", Sha256::digest(b"result")),
                    workspace_root: old_workspace.clone(),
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
    let db =
        rusqlite::Connection::open(rules.join("automations.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TABLE runs(id TEXT); INSERT INTO runs VALUES('run-1');",
    )
    .unwrap();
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
    assert!(fixture.new.join(MARKER).is_file());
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
    assert!(fixture.old.join("logs/old.log").is_file());
    assert!(!fixture.new.join("logs/old.log").exists());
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
    assert!(!fixture.new.exists());
    drop(running);
    write(&fixture.new, "profile.json", br#"{"version":1}"#);
    let error = prepare(&fixture.new, &fixture.old).err().unwrap();
    assert!(error.to_string().contains("FLOWY_DATA_DIR"));
    assert!(!fixture.new.join(MARKER).exists());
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
    assert!(!fixture.new.exists());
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
    assert!(!fixture.new.exists());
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
    assert!(fixture.new.join(MARKER).is_file());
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
    assert!(!fixture.new.join("logs/old.log").exists());
}

#[test]
fn keeps_existing_diagnostics_during_cutover() {
    let fixture = Fixture::new();
    write(&fixture.old, "preferences.json", b"{}");
    write(&fixture.new, "logs/test.log", b"existing diagnostics");
    drop(prepare(&fixture.new, &fixture.old).unwrap());
    assert!(fixture.new.join(MARKER).is_file());
    let preserved = fs::read_dir(fixture.new.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("logs/test.log"))
        .find(|path| path.is_file())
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
    assert!(!fixture.new.exists());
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
    assert!(!abandoned.exists());
    assert!(!parent.join(PENDING).exists());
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
    assert!(!fixture.new.exists());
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
    assert!(!fixture.new.parent().unwrap().exists());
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
    assert!(
        old_queue
            .take(&receipt.id, "before", 2, 10)
            .unwrap()
            .is_some()
    );
    let path = AcceptanceQueue::path(&fixture.old);
    OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(br#"{"event":"taken"}"#)
        .unwrap();
    drop(prepare(&fixture.new, &fixture.old).unwrap());
    let queue = AcceptanceQueue::new(&fixture.new);
    queue.accept(None, "next", 100).unwrap();
    assert!(queue.take(&receipt.id, "after", 101, 10).unwrap().is_some());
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
    assert!(!stage.exists());
    assert!(!parent.join(PENDING).exists());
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
    assert!(!fixture.new.join("telemetry/outbox.jsonl").exists());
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
    assert!(!fixture.new.join(MARKER).exists());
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
