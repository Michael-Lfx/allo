//! Black-box public contract tests for `flowy-memory`.
//!
//! Exercises the public [`flowy_memory::MemoryService`] surface on isolated
//! temporary directories without touching `MemoryStore` or `runtime.sqlite`
//! (raw SQLite connections are used solely in fixture setup / busy-reader tests).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_core::fs;
use flowy_core::persistence::windows_extended_path;
use flowy_memory::{
    CleanupState, ConfirmedMemoryRef, CreateItemInput, CreateSubjectInput,
    DialogueCandidateQuery, DialogueScope, ForgetItemInput, MEMORY_DB_FILENAME,
    MEMORY_SCHEMA_VERSION, ManageItemQuery, ManageScope, MemoryCategory,
    MemoryError, MemoryService, MemoryStatus, MemoryUsageOutcome, PageRequest,
    ReserveUsageInput, SELF_SUBJECT_ID, ScopedReadOutcome, SettleUsageInput,
    SubjectKind, UpdateItemInput,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use sha2::{Digest, Sha256};

struct ScratchDir(PathBuf);

#[expect(clippy::expect_used, reason = "integration test fixture")]
impl ScratchDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flowy-memory-public-contract-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "integration test opens SQLite through windows_extended_path for sidecar/version assertions"
)]
#[expect(clippy::expect_used, reason = "integration test fixture")]
fn open_raw_sqlite(path: &Path, flags: OpenFlags) -> Connection {
    Connection::open_with_flags(windows_extended_path(path), flags)
        .expect("open raw sqlite")
}

fn sidecar_path(db_path: &Path, suffix: &str) -> PathBuf {
    let mut os = db_path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

#[expect(clippy::expect_used, reason = "integration test assertion helper")]
fn assert_no_managed_canary_bytes(db_path: &Path, needles: &[&str]) {
    let wal_path = sidecar_path(db_path, "-wal");
    let mut candidates = vec![db_path.to_path_buf()];
    if fs::exists(&wal_path).expect("check sqlite wal exists") {
        candidates.push(wal_path);
    }
    for candidate in candidates {
        let bytes = fs::read(&candidate).expect("read sqlite file bytes");
        for needle in needles {
            let pat = needle.as_bytes();
            assert!(
                !bytes.windows(pat.len()).any(|w| w == pat),
                "found leftover canary {needle:?} in {}",
                candidate.display()
            );
        }
    }
}

#[expect(clippy::expect_used, reason = "integration test fixture")]
fn sha256_hex(path: &Path) -> String {
    let bytes = fs::read(path).expect("read file for sha256");
    let digest = Sha256::digest(&bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02X}");
    }
    out
}

const fn category_str(category: MemoryCategory) -> &'static str {
    match category {
        MemoryCategory::Fact => "fact",
        MemoryCategory::Preference => "preference",
        MemoryCategory::Redline => "redline",
        MemoryCategory::Note => "note",
    }
}

const fn status_str(status: MemoryStatus) -> &'static str {
    match status {
        MemoryStatus::Active => "active",
        MemoryStatus::Muted => "muted",
    }
}

const fn subject_kind_str(kind: SubjectKind) -> &'static str {
    match kind {
        SubjectKind::SelfSubject => "self",
        SubjectKind::Matter => "matter",
        SubjectKind::Contact => "contact",
    }
}

#[tokio::test]
async fn public_contract_lifecycle_conflict_clone_invalidation_reopen_forget_and_no_runtime_sqlite()
 {
    let dir = ScratchDir::new("lifecycle");
    let db_path = MemoryService::default_db_path(&dir.0);
    assert_eq!(
        db_path.file_name().and_then(|n| n.to_str()),
        Some(MEMORY_DB_FILENAME)
    );

    let service = MemoryService::open(&db_path).expect("open service");
    let clone = service.clone();

    // Two distinct matters with the exact same display name.
    let matter_a = service
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾一期".to_owned(),
            contact_org: None,
        })
        .await
        .expect("create matter A");
    let matter_b = service
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾一期".to_owned(),
            contact_org: None,
        })
        .await
        .expect("create matter B");
    assert_ne!(matter_a.id, matter_b.id);

    let canary_v1 = "PUB_CANARY_V1_9917_翃飍";
    let canary_v2 = "PUB_CANARY_V2_9918_靐龘";
    let created = service
        .create_item(CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Fact,
            title: "含税报价".to_owned(),
            body: format!("32万 {canary_v1}"),
        })
        .await
        .expect("create item");
    assert_eq!(created.row_rev, 1);

    // Clone mutation bumps shared generation and invalidates stale generation on original handle.
    let gen_before = service.current_query_generation();
    let updated = clone
        .update_item(UpdateItemInput {
            scope: ManageScope::Matter {
                matter_id: matter_a.id.clone(),
            },
            item_id: created.id.clone(),
            expected_rev: 1,
            category: MemoryCategory::Fact,
            title: "含税报价".to_owned(),
            body: format!("33万 {canary_v2}"),
        })
        .await
        .expect("update via clone");
    assert_eq!(updated.row_rev, 2);

    let stale = service
        .get_manage_item(
            ManageScope::Matter {
                matter_id: matter_a.id.clone(),
            },
            created.id.clone(),
            false,
            gen_before,
        )
        .await
        .expect("stale read returns Ok(Stale)");
    assert!(
        matches!(stale, ScopedReadOutcome::Stale { .. }),
        "{stale:?}"
    );

    // Optimistic concurrency rejects stale expected_rev.
    let conflict = service
        .update_item(UpdateItemInput {
            scope: ManageScope::Matter {
                matter_id: matter_a.id.clone(),
            },
            item_id: created.id.clone(),
            expected_rev: 1,
            category: MemoryCategory::Fact,
            title: "含税报价".to_owned(),
            body: "覆盖尝试".to_owned(),
        })
        .await
        .expect_err("stale rev must conflict");
    assert!(
        matches!(
            conflict,
            MemoryError::Conflict {
                expected_rev: 1,
                current_rev: 2,
            }
        ),
        "unexpected conflict error: {conflict:?}"
    );

    // Same-name matter B must never read matter A's item.
    let gen_after = service.current_query_generation();
    let in_b = service
        .get_manage_item(
            ManageScope::Matter {
                matter_id: matter_b.id.clone(),
            },
            created.id.clone(),
            false,
            gen_after,
        )
        .await
        .expect("query in matter B");
    assert!(matches!(in_b, ScopedReadOutcome::Fresh { value: None, .. }));

    // Dropping one clone keeps the remaining handle healthy.
    drop(clone);
    let fresh = service
        .get_manage_item(
            ManageScope::Matter {
                matter_id: matter_a.id.clone(),
            },
            created.id.clone(),
            false,
            gen_after,
        )
        .await
        .expect("read after dropping clone");
    assert!(matches!(
        fresh,
        ScopedReadOutcome::Fresh { value: Some(ref item), .. } if item.row_rev == 2
    ));

    // Independent memory crate must never create runtime.sqlite.
    assert!(
        !fs::exists(dir.path("runtime.sqlite"))
            .expect("check runtime.sqlite absent")
    );

    // Close last handle and reopen: data and history persist intact.
    drop(service);
    let reopened = MemoryService::open(&db_path).expect("reopen service");
    let rgen = reopened.current_query_generation();
    let hist = reopened
        .list_manage_item_history(
            ManageScope::Matter {
                matter_id: matter_a.id.clone(),
            },
            created.id.clone(),
            false,
            rgen,
        )
        .await
        .expect("history after reopen");
    match hist {
        ScopedReadOutcome::Fresh { value, .. } => {
            assert_eq!(value.len(), 1);
            assert!(value[0].prev_body.contains(canary_v1));
        }
        ScopedReadOutcome::Stale { .. } => panic!("expected fresh history"),
    }

    // Forget removes row, cascades history, and scrubs managed SQLite/WAL canary bytes.
    let forget = reopened
        .forget_item(ForgetItemInput {
            scope: ManageScope::Matter {
                matter_id: matter_a.id.clone(),
            },
            item_id: created.id.clone(),
            expected_rev: 2,
            include_archived: false,
        })
        .await
        .expect("forget item");
    assert_eq!(forget.cleanup.state, CleanupState::Completed);
    assert_eq!(forget.cleanup.wal_bytes, 0);
    drop(reopened);

    assert_no_managed_canary_bytes(&db_path, &[canary_v1, canary_v2]);

    // Reopen again: forgotten item stays absent and runtime.sqlite still absent.
    let after_forget =
        MemoryService::open(&db_path).expect("reopen after forget");
    let agen = after_forget.current_query_generation();
    let gone = after_forget
        .get_manage_item(
            ManageScope::Matter {
                matter_id: matter_a.id.clone(),
            },
            created.id.clone(),
            true,
            agen,
        )
        .await
        .expect("query after forget reopen");
    assert!(matches!(gone, ScopedReadOutcome::Fresh { value: None, .. }));
    let gone_hist = after_forget
        .list_manage_item_history(
            ManageScope::Matter {
                matter_id: matter_a.id.clone(),
            },
            created.id,
            true,
            agen,
        )
        .await
        .expect_err("history of forgotten item must be NotFound");
    assert!(matches!(gone_hist, MemoryError::NotFound), "{gone_hist:?}");
    let matters = after_forget
        .list_subjects(SubjectKind::Matter, true)
        .await
        .expect("list matters after forget");
    assert!(matters.iter().any(|m| m.id == matter_a.id));
    assert!(matters.iter().any(|m| m.id == matter_b.id));
    assert!(
        !fs::exists(dir.path("runtime.sqlite"))
            .expect("check runtime.sqlite absent")
    );
}

#[tokio::test]
async fn public_contract_rejects_foreign_file_and_unknown_version_without_mutation()
 {
    let dir = ScratchDir::new("reject-foreign");

    let foreign = dir.path("foreign.sqlite");
    let sentinel = b"FOREIGN_NON_SQLITE_PAYLOAD_9919".to_vec();
    fs::write(&foreign, &sentinel).expect("write foreign file");
    assert!(matches!(
        MemoryService::open(&foreign),
        Err(MemoryError::InvalidDatabaseFile { .. })
    ));
    assert_eq!(fs::read(&foreign).expect("read foreign"), sentinel);
    assert!(
        !fs::exists(sidecar_path(&foreign, "-wal"))
            .expect("check foreign wal absent")
    );
    assert!(
        !fs::exists(sidecar_path(&foreign, "-shm"))
            .expect("check foreign shm absent")
    );

    let future = dir.path("future.sqlite");
    {
        let conn = open_raw_sqlite(
            &future,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        conn.execute_batch(
            "CREATE TABLE unrelated(x INT); PRAGMA user_version = 99;",
        )
        .expect("seed v99 db");
    }
    let before_bytes = fs::read(&future).expect("read v99 bytes");
    assert!(matches!(
        MemoryService::open(&future),
        Err(MemoryError::UnsupportedSchemaVersion {
            found: 99,
            expected,
        }) if expected == MEMORY_SCHEMA_VERSION
    ));
    assert_eq!(
        fs::read(&future).expect("read v99 bytes after"),
        before_bytes
    );
    assert!(
        !fs::exists(sidecar_path(&future, "-wal"))
            .expect("check v99 wal absent")
    );
    assert!(
        !fs::exists(sidecar_path(&future, "-shm"))
            .expect("check v99 shm absent")
    );
}

#[tokio::test]
async fn public_contract_busy_wal_reader_reports_pending_and_retry_completes() {
    let dir = ScratchDir::new("busy-wal");
    let db_path = MemoryService::default_db_path(&dir.0);
    let service = MemoryService::open(&db_path).expect("open service");

    let canary = "PUB_BUSY_WAL_CANARY_9920_靐";
    let item = service
        .create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Note,
            title: "忙读清理测试".to_owned(),
            body: canary.to_owned(),
        })
        .await
        .expect("create item");

    // Hold a live WAL read snapshot so TRUNCATE checkpoint cannot complete yet.
    let reader = open_raw_sqlite(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    );
    reader
        .execute_batch("BEGIN DEFERRED;")
        .expect("begin deferred");
    let count: i64 = reader
        .query_row("SELECT COUNT(*) FROM memory_item;", [], |r| r.get(0))
        .expect("pin snapshot");
    assert_eq!(count, 1);

    let outcome = service
        .forget_item(ForgetItemInput {
            scope: ManageScope::SelfGlobal,
            item_id: item.id.clone(),
            expected_rev: 1,
            include_archived: false,
        })
        .await
        .expect("logical delete commits while reader holds snapshot");
    assert_eq!(outcome.cleanup.state, CleanupState::Pending);
    assert_eq!(
        service
            .cleanup_status()
            .await
            .expect("cleanup status")
            .state,
        CleanupState::Pending
    );

    let gen_now = service.current_query_generation();
    let gone = service
        .get_manage_item(ManageScope::SelfGlobal, item.id, true, gen_now)
        .await
        .expect("read after logical forget");
    assert!(matches!(gone, ScopedReadOutcome::Fresh { value: None, .. }));

    // Release reader snapshot and retry cleanup.
    drop(reader);
    let retried = service.retry_cleanup().await.expect("retry cleanup");
    assert_eq!(retried.state, CleanupState::Completed);
    assert_eq!(retried.wal_bytes, 0);
    drop(service);

    assert_no_managed_canary_bytes(&db_path, &[canary]);
}

#[tokio::test]
#[ignore = "requires FLOWY_MEMORY_V1_FIXTURE_DIR pointing to pre-split synthetic v1 fixture; run explicitly with --ignored --exact"]
async fn public_contract_reopens_external_presplit_v1_fixture() {
    let fixture_dir = PathBuf::from(
        std::env::var_os("FLOWY_MEMORY_V1_FIXTURE_DIR")
            .expect("FLOWY_MEMORY_V1_FIXTURE_DIR must be set"),
    );
    let src_db = fixture_dir.join(MEMORY_DB_FILENAME);
    let expected_sha =
        fs::read_to_string(fixture_dir.join("memory.sqlite.sha256"))
            .expect("read sha256 file");
    let expected_sha = expected_sha
        .split_whitespace()
        .next()
        .expect("non-empty sha256")
        .to_ascii_uppercase();
    assert_eq!(
        sha256_hex(&src_db),
        expected_sha,
        "source fixture SHA mismatch"
    );

    let expected: Value = serde_json::from_str(
        &fs::read_to_string(fixture_dir.join("expected.json"))
            .expect("read expected.json"),
    )
    .expect("parse expected.json");

    let scratch = ScratchDir::new("presplit-v1");
    let copy_db = scratch.path(MEMORY_DB_FILENAME);
    fs::copy(&src_db, &copy_db).expect("copy v1 fixture");

    let service =
        MemoryService::open(&copy_db).expect("open copied v1 fixture");
    let query_gen = service.current_query_generation();

    let matters = service
        .list_subjects(SubjectKind::Matter, true)
        .await
        .expect("list matters");
    let contacts = service
        .list_subjects(SubjectKind::Contact, true)
        .await
        .expect("list contacts");
    let all_subjects: Vec<_> = matters.into_iter().chain(contacts).collect();

    let exp_subjects = expected["subjects"].as_object().expect("subjects map");
    assert_eq!(all_subjects.len(), exp_subjects.len());
    for exp in exp_subjects.values() {
        let id = exp["id"].as_str().expect("subject id");
        let actual = all_subjects
            .iter()
            .find(|s| s.id == id)
            .unwrap_or_else(|| panic!("missing subject {id}"));
        assert_eq!(
            subject_kind_str(actual.kind),
            exp["kind"].as_str().unwrap()
        );
        assert_eq!(actual.name, exp["name"].as_str().unwrap());
        assert_eq!(actual.contact_org.as_deref(), exp["contact_org"].as_str());
        assert_eq!(actual.archived, exp["archived"].as_bool().unwrap());
        assert_eq!(actual.row_rev, exp["row_rev"].as_i64().unwrap());
        assert_eq!(
            actual.created_at_ms,
            exp["created_at_ms"].as_i64().unwrap()
        );
        assert_eq!(
            actual.updated_at_ms,
            exp["updated_at_ms"].as_i64().unwrap()
        );
    }

    let matter_a_id =
        exp_subjects["matter_a"]["id"].as_str().unwrap().to_owned();
    let matter_b_id = exp_subjects["matter_b_archived"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let contact_w1_id = exp_subjects["contact_w1"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let check_manage = |ids: Vec<String>, key: &str| {
        let want: Vec<String> = expected["manage_order"][key]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(ids, want, "manage_order mismatch for {key}");
    };

    for (key, scope, include_muted, include_archived) in [
        ("self_active", ManageScope::SelfGlobal, false, false),
        ("self_with_muted", ManageScope::SelfGlobal, true, false),
        (
            "matter_a",
            ManageScope::Matter {
                matter_id: matter_a_id.clone(),
            },
            false,
            false,
        ),
        (
            "matter_b_archived",
            ManageScope::Matter {
                matter_id: matter_b_id.clone(),
            },
            true,
            true,
        ),
        (
            "contact_w1_in_a",
            ManageScope::ContactInMatter {
                contact_id: contact_w1_id.clone(),
                matter_id: matter_a_id.clone(),
            },
            false,
            false,
        ),
    ] {
        let res = service
            .list_manage_items(
                ManageItemQuery {
                    scope,
                    search_query: String::new(),
                    include_muted,
                    include_archived,
                    page: PageRequest::default(),
                },
                query_gen,
            )
            .await
            .expect("list manage items");
        let ScopedReadOutcome::Fresh { value, .. } = res else {
            panic!("expected fresh manage page for {key}");
        };
        check_manage(value.items.into_iter().map(|i| i.id).collect(), key);
    }

    for (key, scope) in [
        ("global", DialogueScope::Global),
        (
            "matter_a",
            DialogueScope::Matter {
                matter_id: matter_a_id.clone(),
            },
        ),
        (
            "matter_a_and_global",
            DialogueScope::MatterAndGlobal {
                matter_id: matter_a_id.clone(),
            },
        ),
    ] {
        let res = service
            .list_dialogue_candidates(
                DialogueCandidateQuery {
                    scope,
                    search_query: String::new(),
                    page: PageRequest::default(),
                },
                query_gen,
            )
            .await
            .expect("list dialogue candidates");
        let ScopedReadOutcome::Fresh { value, .. } = res else {
            panic!("expected fresh dialogue page for {key}");
        };
        let want: Vec<String> = expected["dialogue_order"][key]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        let got: Vec<String> = value.items.into_iter().map(|i| i.id).collect();
        assert_eq!(got, want, "dialogue_order mismatch for {key}");
    }

    // Verify quote_v2 detail and history fields.
    let exp_quote = &expected["items"]["quote_v2"];
    let quote_id = exp_quote["id"].as_str().unwrap().to_owned();
    let quote_res = service
        .get_manage_item(
            ManageScope::Matter {
                matter_id: matter_a_id.clone(),
            },
            quote_id.clone(),
            false,
            query_gen,
        )
        .await
        .expect("get quote_v2");
    let ScopedReadOutcome::Fresh {
        value: Some(quote), ..
    } = quote_res
    else {
        panic!("expected quote_v2");
    };
    assert_eq!(quote.title, exp_quote["title"].as_str().unwrap());
    assert_eq!(quote.body, exp_quote["body"].as_str().unwrap());
    assert_eq!(
        category_str(quote.category),
        exp_quote["category"].as_str().unwrap()
    );
    assert_eq!(
        status_str(quote.status),
        exp_quote["status"].as_str().unwrap()
    );
    assert_eq!(quote.row_rev, exp_quote["row_rev"].as_i64().unwrap());

    let hist_res = service
        .list_manage_item_history(
            ManageScope::Matter {
                matter_id: matter_a_id,
            },
            quote_id,
            false,
            query_gen,
        )
        .await
        .expect("quote history");
    let ScopedReadOutcome::Fresh { value: hist, .. } = hist_res else {
        panic!("expected fresh quote history");
    };
    let exp_hist = expected["quote_history"].as_array().unwrap();
    assert_eq!(hist.len(), exp_hist.len());
    for (actual, exp) in hist.iter().zip(exp_hist) {
        assert_eq!(actual.prev_body, exp["prev_body"].as_str().unwrap());
        assert_eq!(actual.row_rev, exp["row_rev"].as_i64().unwrap());
    }

    drop(service);
    // Upgraded copy must be at MEMORY_SCHEMA_VERSION; original fixture must remain untouched.
    {
        let raw = open_raw_sqlite(
            &copy_db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        let ver: u32 = raw
            .query_row("PRAGMA user_version;", [], |r| r.get(0))
            .expect("upgraded user_version");
        assert_eq!(ver, MEMORY_SCHEMA_VERSION);
    }
    assert_eq!(
        sha256_hex(&src_db),
        expected_sha,
        "source fixture was mutated"
    );
    assert!(
        !fs::exists(scratch.path("runtime.sqlite"))
            .expect("check runtime.sqlite absent")
    );
}

#[tokio::test]
async fn public_contract_source_excerpt_roundtrip_scope_and_stale_generation() {
    let dir = ScratchDir::new("excerpt-roundtrip");
    let db_path = MemoryService::default_db_path(&dir.0);
    let service = MemoryService::open(&db_path).expect("open service");

    let matter_a = service
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾一期".to_owned(),
            contact_org: None,
        })
        .await
        .expect("matter A");
    let scope_a = ManageScope::Matter {
        matter_id: matter_a.id.clone(),
    };
    let excerpt = "32万  只供试算，\n不要报价 🚫 PUB_EXCERPT_9921";
    let item = service
        .create_item_with_excerpt(
            CreateItemInput {
                subject_id: matter_a.id.clone(),
                matter_id: Some(matter_a.id.clone()),
                category: MemoryCategory::Redline,
                title: "试算红线".to_owned(),
                body: "不可对外报价".to_owned(),
            },
            Some(excerpt.to_owned()),
        )
        .await
        .expect("create with excerpt");

    let stale_gen = service.current_query_generation();
    let fresh_gen = service.invalidate_queries();
    let stale = service
        .get_manage_item_detail(
            scope_a.clone(),
            item.id.clone(),
            false,
            stale_gen,
        )
        .await
        .expect("stale detail");
    assert!(matches!(stale, ScopedReadOutcome::Stale { .. }));

    let detail = service
        .get_manage_item_detail(
            scope_a.clone(),
            item.id.clone(),
            false,
            fresh_gen,
        )
        .await
        .expect("fresh detail");
    match detail {
        ScopedReadOutcome::Fresh { value: Some(d), .. } => {
            assert_eq!(d.item.body, "不可对外报价");
            assert_eq!(d.source_excerpt.as_deref(), Some(excerpt));
        }
        other => panic!("unexpected detail outcome: {other:?}"),
    }

    let forget = service
        .forget_item(ForgetItemInput {
            scope: scope_a,
            item_id: item.id,
            expected_rev: 1,
            include_archived: false,
        })
        .await
        .expect("forget");
    assert_eq!(forget.cleanup.state, CleanupState::Completed);
    drop(service);
    assert_no_managed_canary_bytes(&db_path, &["PUB_EXCERPT_9921"]);
}

#[tokio::test]
async fn public_contract_v3_usage_gate_and_settle_epoch_isolation() {
    let dir = ScratchDir::new("v3-usage-gate");
    let db_path = MemoryService::default_db_path(&dir.0);
    let service = MemoryService::open(&db_path).expect("open v3 service");
    let clone = service.clone();

    let item = service
        .create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Fact,
            title: "报价口径".to_owned(),
            body: "32万含税".to_owned(),
        })
        .await
        .expect("create item");

    let epoch_before = service.current_mutation_epoch();
    let batch = service
        .reserve_memory_usage(ReserveUsageInput {
            scope: DialogueScope::Global,
            turn_id: "turn-pub-1".to_owned(),
            session_id: "sess-pub-1".to_owned(),
            items: vec![ConfirmedMemoryRef {
                item_id: item.id.clone(),
                expected_rev: item.row_rev,
                expected_title: item.title.clone(),
                expected_body: item.body.clone(),
            }],
        })
        .await
        .expect("reserve usage");
    assert_eq!(batch.mutation_epoch, epoch_before);
    assert_eq!(
        service.current_mutation_epoch(),
        epoch_before,
        "reserve_memory_usage must not bump mutation_epoch"
    );

    // Search invalidation does not invalidate the mutation delivery gate.
    let _ = clone.invalidate_queries();
    let gate_ok = service.with_delivery_gate(batch.mutation_epoch, || {
        Ok::<&'static str, &'static str>("dispatched")
    });
    assert_eq!(gate_ok.expect("gate open"), Ok("dispatched"));

    // Settling usage to answered MUST NOT bump mutation_epoch.
    let updated_rows = service
        .settle_memory_usage(SettleUsageInput {
            item_ids: vec![item.id.clone()],
            turn_id: "turn-pub-1".to_owned(),
            session_id: "sess-pub-1".to_owned(),
            outcome: MemoryUsageOutcome::Answered,
        })
        .await
        .expect("settle answered");
    assert_eq!(updated_rows, 1);
    assert_eq!(
        service.current_mutation_epoch(),
        epoch_before,
        "settle_memory_usage must not bump mutation_epoch"
    );

    // Reserve a second turn, then mutate via clone -> delivery gate rejects stale epoch.
    let batch2 = service
        .reserve_memory_usage(ReserveUsageInput {
            scope: DialogueScope::Global,
            turn_id: "turn-pub-2".to_owned(),
            session_id: "sess-pub-1".to_owned(),
            items: vec![ConfirmedMemoryRef {
                item_id: item.id.clone(),
                expected_rev: item.row_rev,
                expected_title: item.title.clone(),
                expected_body: item.body.clone(),
            }],
        })
        .await
        .expect("reserve turn 2");
    let _ = clone
        .update_item(UpdateItemInput {
            scope: ManageScope::SelfGlobal,
            item_id: item.id.clone(),
            expected_rev: 1,
            category: MemoryCategory::Fact,
            title: "报价口径".to_owned(),
            body: "33万含税".to_owned(),
        })
        .await
        .expect("update via clone");
    assert!(
        service
            .with_delivery_gate(batch2.mutation_epoch, || Ok::<(), ()>(()))
            .is_err(),
        "delivery gate must reject stale mutation_epoch after clone edit"
    );

    // Forget cascades memory_usage and late settle updates 0 rows (never UPSERTs).
    let forget = clone
        .forget_item(ForgetItemInput {
            scope: ManageScope::SelfGlobal,
            item_id: item.id.clone(),
            expected_rev: 2,
            include_archived: false,
        })
        .await
        .expect("forget item");
    assert_eq!(forget.cleanup.state, CleanupState::Completed);

    let late_rows = service
        .settle_memory_usage(SettleUsageInput {
            item_ids: vec![item.id],
            turn_id: "turn-pub-2".to_owned(),
            session_id: "sess-pub-1".to_owned(),
            outcome: MemoryUsageOutcome::NotSent,
        })
        .await
        .expect("late settle succeeds with 0 rows");
    assert_eq!(late_rows, 0);

    drop(clone);
    drop(service);
    let raw = open_raw_sqlite(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    );
    let remaining: i64 = raw
        .query_row("SELECT COUNT(*) FROM memory_usage;", [], |r| r.get(0))
        .expect("count memory_usage");
    assert_eq!(remaining, 0, "forget must cascade all memory_usage rows");
}
