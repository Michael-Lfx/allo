//! Internal store acceptance tests for `flowy-memory` (DM-09..DM-14).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::store::MemoryStore;
use crate::types::MEMORY_BUSY_TIMEOUT_MS;
use crate::{
    CleanupState, ConfirmedMemoryRef, CreateItemInput, CreateSubjectInput,
    DialogueCandidateQuery, DialogueScope, ForgetItemInput, MEMORY_DB_FILENAME,
    MEMORY_SCHEMA_VERSION, ManageItemQuery, ManageScope, MemoryCategory,
    MemoryError, MemoryStatus, MemoryUsageOutcome, PageRequest,
    PreviewItemStatus, PreviewSelectionRef, ReserveUsageInput, SELF_SUBJECT_ID,
    SetItemStatusInput, SettleUsageInput, SubjectKind, UpdateItemInput,
    UpdateSubjectInput,
};
use flowy_core::fs;
use flowy_core::persistence::{atomic_write_durable, windows_extended_path};
use rusqlite::{Connection, OpenFlags, params};

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flowy-memory-store-it-{tag}-{}-{}",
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

fn wal_path(db_path: &Path) -> PathBuf {
    let mut os = OsString::from(db_path.as_os_str());
    os.push("-wal");
    PathBuf::from(os)
}

fn shm_path(db_path: &Path) -> PathBuf {
    let mut os = OsString::from(db_path.as_os_str());
    os.push("-shm");
    PathBuf::from(os)
}

#[expect(
    clippy::disallowed_methods,
    reason = "test helper normalizes path via windows_extended_path for adversarial SQLite setup"
)]
fn open_raw_sqlite(path: &Path, flags: OpenFlags) -> Connection {
    Connection::open_with_flags(windows_extended_path(path), flags)
        .expect("open raw sqlite connection")
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn assert_no_canary_bytes(db_path: &Path, needles: &[&str]) {
    let main_bytes = fs::read(db_path).expect("read main sqlite bytes");
    let wal_file = wal_path(db_path);
    let wal_bytes = if fs::exists(&wal_file).expect("probe wal exists") {
        fs::read(&wal_file).expect("read wal bytes")
    } else {
        Vec::new()
    };
    for needle in needles {
        assert!(
            !contains_subslice(&main_bytes, needle.as_bytes()),
            "main db still contains forbidden bytes for '{needle}'"
        );
        assert!(
            !contains_subslice(&wal_bytes, needle.as_bytes()),
            "wal file still contains forbidden bytes for '{needle}'"
        );
    }
}

fn assert_reject_preserves_bytes_and_sidecars(
    db_path: &Path,
    expected_before: &[u8],
    check_err: impl FnOnce(MemoryError),
) {
    let wal_before = fs::exists(wal_path(db_path)).expect("probe wal before");
    let shm_before = fs::exists(shm_path(db_path)).expect("probe shm before");
    let err = MemoryStore::open(db_path)
        .expect_err("expected invalid/foreign database to be rejected");
    check_err(err);

    let after = fs::read(db_path).expect("read file bytes after rejection");
    assert_eq!(
        after, expected_before,
        "rejected database file bytes MUST remain 100% unchanged"
    );
    assert_eq!(
        fs::exists(wal_path(db_path)).expect("probe wal after"),
        wal_before,
        "rejection must not create or delete -wal sidecar"
    );
    assert_eq!(
        fs::exists(shm_path(db_path)).expect("probe shm after"),
        shm_before,
        "rejection must not create or delete -shm sidecar"
    );
}

#[test]
fn dm09_lifecycle_create_reopen_edit_history_mute_resume_forget() {
    let dir = ScratchDir::new("dm09");
    let db_path = dir.path(MEMORY_DB_FILENAME);

    let mut store = MemoryStore::open(&db_path).expect("open fresh store");
    let pragmas = store.verify_pragmas().expect("verify pragmas");
    assert_eq!(pragmas.journal_mode, "wal");
    assert!(pragmas.foreign_keys);
    assert!(pragmas.secure_delete);
    assert_eq!(pragmas.busy_timeout_ms, i64::from(MEMORY_BUSY_TIMEOUT_MS));
    assert_eq!(pragmas.synchronous, 2);

    // Verify exact 5-table v3 schema, 2 indexes, 0 triggers, user_version = 3, sub-self seed.
    {
        let raw = open_raw_sqlite(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        let user_version: u32 = raw
            .query_row("PRAGMA user_version;", [], |r| r.get(0))
            .expect("user_version");
        assert_eq!(user_version, MEMORY_SCHEMA_VERSION);

        let mut table_stmt = raw
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .expect("prepare table query");
        let tables: Vec<String> = table_stmt
            .query_map([], |r| r.get(0))
            .expect("query tables")
            .collect::<Result<_, _>>()
            .expect("collect tables");
        assert_eq!(
            tables,
            vec![
                "memory_history",
                "memory_item",
                "memory_source_excerpt",
                "memory_subject",
                "memory_usage"
            ]
        );

        let mut idx_stmt = raw
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'index' AND name NOT LIKE 'sqlite_autoindex_%' ORDER BY name",
            )
            .expect("prepare index query");
        let indexes: Vec<String> = idx_stmt
            .query_map([], |r| r.get(0))
            .expect("query indexes")
            .collect::<Result<_, _>>()
            .expect("collect indexes");
        assert_eq!(indexes, vec!["idx_memory_owner", "idx_memory_scope"]);

        let trigger_count: i64 = raw
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger'",
                [],
                |r| r.get(0),
            )
            .expect("trigger count");
        assert_eq!(trigger_count, 0);
    }

    // Seeded `sub-self` exists and cannot be mutated, archived, or duplicated.
    let self_sub = store
        .get_subject(SELF_SUBJECT_ID, false)
        .expect("get sub-self")
        .expect("sub-self seeded");
    assert_eq!(self_sub.kind, SubjectKind::SelfSubject);
    assert!(!self_sub.archived);

    assert!(matches!(
        store.create_subject(CreateSubjectInput {
            kind: SubjectKind::SelfSubject,
            name: "other self".to_owned(),
            contact_org: None,
        }),
        Err(MemoryError::Validation { .. })
    ));
    assert!(matches!(
        store.archive_subject(SELF_SUBJECT_ID, 1),
        Err(MemoryError::Validation { .. })
    ));
    assert!(matches!(
        store.update_subject(UpdateSubjectInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            expected_rev: 1,
            name: "hacked".to_owned(),
            contact_org: None,
        }),
        Err(MemoryError::Validation { .. })
    ));

    // Create matter 青禾一期 and item 32万.
    let matter = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾一期".to_owned(),
            contact_org: None,
        })
        .expect("create matter 青禾一期");
    assert_eq!(matter.kind, SubjectKind::Matter);
    assert_eq!(matter.row_rev, 1);

    // Duplicate subject names are allowed with distinct IDs.
    let dup_matter = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾一期".to_owned(),
            contact_org: None,
        })
        .expect("duplicate subject name allowed");
    assert_ne!(matter.id, dup_matter.id);

    // Input boundary validation: blank, embedded NUL, and >max chars rejected.
    assert!(matches!(
        store.create_item(CreateItemInput {
            subject_id: matter.id.clone(),
            matter_id: Some(matter.id.clone()),
            category: MemoryCategory::Fact,
            title: "   \t\n ".to_owned(),
            body: "valid".to_owned(),
        }),
        Err(MemoryError::Validation { .. })
    ));
    assert!(matches!(
        store.create_item(CreateItemInput {
            subject_id: matter.id.clone(),
            matter_id: Some(matter.id.clone()),
            category: MemoryCategory::Fact,
            title: "bad\0title".to_owned(),
            body: "valid".to_owned(),
        }),
        Err(MemoryError::Validation { .. })
    ));
    assert!(matches!(
        store.create_item(CreateItemInput {
            subject_id: matter.id.clone(),
            matter_id: Some(matter.id.clone()),
            category: MemoryCategory::Fact,
            title: "标".repeat(161),
            body: "valid".to_owned(),
        }),
        Err(MemoryError::Validation { .. })
    ));
    assert!(matches!(
        store.create_item(CreateItemInput {
            subject_id: matter.id.clone(),
            matter_id: Some(matter.id.clone()),
            category: MemoryCategory::Fact,
            title: "有效标题".to_owned(),
            body: "正".repeat(4001),
        }),
        Err(MemoryError::Validation { .. })
    ));

    let item = store
        .create_item(CreateItemInput {
            subject_id: matter.id.clone(),
            matter_id: Some(matter.id.clone()),
            category: MemoryCategory::Fact,
            title: "正式含税报价".to_owned(),
            body: "32万".to_owned(),
        })
        .expect("create 32万 item");
    assert_eq!(item.row_rev, 1);
    assert_eq!(item.status, MemoryStatus::Active);

    // Close and reopen.
    drop(store);
    let mut store = MemoryStore::open(&db_path).expect("reopen store");
    let scope = ManageScope::Matter {
        matter_id: matter.id.clone(),
    };

    // Edit 32万 -> 33万.
    let edited = store
        .update_item(UpdateItemInput {
            scope: scope.clone(),
            item_id: item.id.clone(),
            expected_rev: 1,
            category: MemoryCategory::Fact,
            title: "正式含税报价".to_owned(),
            body: "33万".to_owned(),
        })
        .expect("edit to 33万");
    assert_eq!(edited.row_rev, 2);
    assert_eq!(edited.body, "33万");

    let detail = store
        .get_item(&scope, &item.id, false)
        .expect("get detail")
        .expect("item present");
    assert_eq!(detail.body, "33万");

    // Inspect history shows 32万.
    let history = store
        .list_item_history(&scope, &item.id, false)
        .expect("list history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].row_rev, 1);
    assert_eq!(history[0].prev_title, "正式含税报价");
    assert_eq!(history[0].prev_body, "32万");
    assert_eq!(history[0].prev_category, MemoryCategory::Fact);

    // Pause (muted): hidden from default search & dialogue, visible with include_muted.
    let muted = store
        .set_item_status(SetItemStatusInput {
            scope: scope.clone(),
            item_id: item.id.clone(),
            expected_rev: 2,
            status: MemoryStatus::Muted,
        })
        .expect("pause item");
    assert_eq!(muted.status, MemoryStatus::Muted);
    assert_eq!(muted.row_rev, 3);
    assert_eq!(
        store
            .list_item_history(&scope, &item.id, false)
            .expect("history after mute")
            .len(),
        1,
        "status toggle must not duplicate body into memory_history"
    );

    let default_list = store
        .list_items(&ManageItemQuery {
            scope: scope.clone(),
            search_query: "33万".to_owned(),
            include_muted: false,
            include_archived: false,
            page: PageRequest::default(),
        })
        .expect("list default");
    assert_eq!(default_list.items, Vec::new());

    let dialogue_list = store
        .list_dialogue_candidates(&DialogueCandidateQuery {
            scope: DialogueScope::MatterAndGlobal {
                matter_id: matter.id.clone(),
            },
            search_query: String::new(),
            page: PageRequest::default(),
        })
        .expect("dialogue list while muted");
    assert_eq!(dialogue_list.items, Vec::new());

    let muted_list = store
        .list_items(&ManageItemQuery {
            scope: scope.clone(),
            search_query: String::new(),
            include_muted: true,
            include_archived: false,
            page: PageRequest::default(),
        })
        .expect("list with muted");
    assert_eq!(muted_list.items.len(), 1);
    assert_eq!(muted_list.items[0].status, MemoryStatus::Muted);

    // Resume: visible again.
    let resumed = store
        .set_item_status(SetItemStatusInput {
            scope: scope.clone(),
            item_id: item.id.clone(),
            expected_rev: 3,
            status: MemoryStatus::Active,
        })
        .expect("resume item");
    assert_eq!(resumed.status, MemoryStatus::Active);
    assert_eq!(resumed.row_rev, 4);

    let dialogue_after_resume = store
        .list_dialogue_candidates(&DialogueCandidateQuery {
            scope: DialogueScope::Matter {
                matter_id: matter.id,
            },
            search_query: String::new(),
            page: PageRequest::default(),
        })
        .expect("dialogue after resume");
    assert_eq!(dialogue_after_resume.items.len(), 1);
    assert_eq!(dialogue_after_resume.items[0].body_preview, "33万");

    // Forget -> close & reopen -> item and history completely gone.
    let forget = store
        .forget_item(ForgetItemInput {
            scope: scope.clone(),
            item_id: item.id.clone(),
            expected_rev: 4,
            include_archived: false,
        })
        .expect("forget item");
    assert_eq!(forget.cleanup.state, CleanupState::Completed);

    drop(store);
    let reopened = MemoryStore::open(&db_path).expect("reopen after forget");
    assert!(
        reopened
            .get_item(&scope, &item.id, true)
            .expect("get forgotten")
            .is_none()
    );
    assert!(matches!(
        reopened.list_item_history(&scope, &item.id, true),
        Err(MemoryError::NotFound)
    ));
    let raw = open_raw_sqlite(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    );
    let item_count: i64 = raw
        .query_row("SELECT COUNT(*) FROM memory_item", [], |r| r.get(0))
        .expect("item count");
    let hist_count: i64 = raw
        .query_row("SELECT COUNT(*) FROM memory_history", [], |r| r.get(0))
        .expect("history count");
    assert_eq!(item_count, 0);
    assert_eq!(hist_count, 0);
}

#[test]
fn dm10_isolation_restrict_fk_write_rejection_and_dirty_row_defense() {
    let dir = ScratchDir::new("dm10");
    let db_path = dir.path(MEMORY_DB_FILENAME);
    let mut store = MemoryStore::open(&db_path).expect("open store");

    let matter_a = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾一期".to_owned(),
            contact_org: None,
        })
        .expect("matter A");
    let matter_b = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "星辰二期".to_owned(),
            contact_org: None,
        })
        .expect("matter B");
    let matter_arch = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "旧归档事项".to_owned(),
            contact_org: None,
        })
        .expect("matter archived");
    let contact_c = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Contact,
            name: "张三".to_owned(),
            contact_org: Some("青禾客户".to_owned()),
        })
        .expect("contact C");
    let contact_d = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Contact,
            name: "李四".to_owned(),
            contact_org: None,
        })
        .expect("contact D");

    // Non-contact cannot carry contact_org.
    assert!(matches!(
        store.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "无效组织事项".to_owned(),
            contact_org: Some("org".to_owned()),
        }),
        Err(MemoryError::Validation { .. })
    ));

    // Create valid items across scopes.
    let self_item = store
        .create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Preference,
            title: "默认语气".to_owned(),
            body: "简洁直接".to_owned(),
        })
        .expect("self item");
    let item_a = store
        .create_item(CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Fact,
            title: "青禾报价".to_owned(),
            body: "32万".to_owned(),
        })
        .expect("matter A item");
    let contact_c_in_a = store
        .create_item(CreateItemInput {
            subject_id: contact_c.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Note,
            title: "联系人青禾偏好".to_owned(),
            body: "周三发对账单".to_owned(),
        })
        .expect("contact C in matter A");
    let contact_c_global = store
        .create_item(CreateItemInput {
            subject_id: contact_c.id.clone(),
            matter_id: None,
            category: MemoryCategory::Preference,
            title: "联系人全局偏好".to_owned(),
            body: "发邮件抄送财务".to_owned(),
        })
        .expect("contact C global");
    let item_b = store
        .create_item(CreateItemInput {
            subject_id: matter_b.id.clone(),
            matter_id: Some(matter_b.id.clone()),
            category: MemoryCategory::Fact,
            title: "星辰预算".to_owned(),
            body: "80万".to_owned(),
        })
        .expect("matter B item");

    // Record a history row on item_a so we can verify cross-scope history rejection.
    let item_a = store
        .update_item(UpdateItemInput {
            scope: ManageScope::Matter {
                matter_id: matter_a.id.clone(),
            },
            item_id: item_a.id,
            expected_rev: 1,
            category: MemoryCategory::Fact,
            title: "青禾报价".to_owned(),
            body: "33万".to_owned(),
        })
        .expect("edit item A");

    // 1. Write-side invalid scope rejections.
    assert!(matches!(
        store.create_item(CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: None,
            category: MemoryCategory::Fact,
            title: "缺范围".to_owned(),
            body: "bad".to_owned(),
        }),
        Err(MemoryError::InvalidScope { .. })
    ));
    assert!(matches!(
        store.create_item(CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: Some(matter_b.id.clone()),
            category: MemoryCategory::Fact,
            title: "错绑B".to_owned(),
            body: "bad".to_owned(),
        }),
        Err(MemoryError::InvalidScope { .. })
    ));
    assert!(matches!(
        store.create_item(CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: Some(contact_c.id.clone()),
            category: MemoryCategory::Fact,
            title: "联系人作范围".to_owned(),
            body: "bad".to_owned(),
        }),
        Err(MemoryError::InvalidScope { .. })
    ));
    assert!(matches!(
        store.create_item(CreateItemInput {
            subject_id: contact_c.id.clone(),
            matter_id: Some(contact_d.id.clone()),
            category: MemoryCategory::Note,
            title: "联系人绑定联系人".to_owned(),
            body: "bad".to_owned(),
        }),
        Err(MemoryError::InvalidScope { .. })
    ));
    assert!(matches!(
        store.create_item(CreateItemInput {
            subject_id: contact_c.id.clone(),
            matter_id: Some(SELF_SUBJECT_ID.to_owned()),
            category: MemoryCategory::Note,
            title: "联系人绑定self".to_owned(),
            body: "bad".to_owned(),
        }),
        Err(MemoryError::InvalidScope { .. })
    ));
    assert!(matches!(
        store.create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Preference,
            title: "self绑定事项".to_owned(),
            body: "bad".to_owned(),
        }),
        Err(MemoryError::InvalidScope { .. })
    ));

    // Archive matter_arch -> writing to archived matter must fail.
    let matter_arch = store
        .archive_subject(&matter_arch.id, 1)
        .expect("archive matter_arch");
    assert!(matter_arch.archived);
    assert!(matches!(
        store.create_item(CreateItemInput {
            subject_id: matter_arch.id.clone(),
            matter_id: Some(matter_arch.id.clone()),
            category: MemoryCategory::Fact,
            title: "归档事项写".to_owned(),
            body: "bad".to_owned(),
        }),
        Err(MemoryError::InvalidScope { .. })
    ));
    assert!(matches!(
        store.create_item(CreateItemInput {
            subject_id: contact_c.id.clone(),
            matter_id: Some(matter_arch.id.clone()),
            category: MemoryCategory::Note,
            title: "联系人写归档事项".to_owned(),
            body: "bad".to_owned(),
        }),
        Err(MemoryError::InvalidScope { .. })
    ));

    // 2. ON DELETE RESTRICT enforcement on both subject_id and matter_id.
    {
        let raw = open_raw_sqlite(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        raw.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("enable FK");
        assert!(
            raw.execute(
                "DELETE FROM memory_subject WHERE id = ?1",
                params![matter_a.id],
            )
            .is_err(),
            "deleting matter A referenced by contact C item must fail via ON DELETE RESTRICT"
        );
        assert!(
            raw.execute(
                "DELETE FROM memory_subject WHERE id = ?1",
                params![contact_c.id],
            )
            .is_err(),
            "deleting contact C referenced by item must fail via ON DELETE RESTRICT"
        );

        // 3. Inject ALL dirty-row classes directly via raw SQL bypassing Rust write guards!
        let dirty_rows: [(&str, &str, Option<&str>, &str); 7] = [
            (
                "dirty-self-matter",
                SELF_SUBJECT_ID,
                Some(&matter_a.id),
                "脏self带事项",
            ),
            ("dirty-matter-null", &matter_a.id, None, "脏事项缺范围"),
            (
                "dirty-matter-wrong",
                &matter_a.id,
                Some(&matter_b.id),
                "脏事项错绑B",
            ),
            (
                "dirty-matter-contact",
                &matter_a.id,
                Some(&contact_c.id),
                "脏事项绑联系人",
            ),
            (
                "dirty-contact-contact",
                &contact_c.id,
                Some(&contact_d.id),
                "脏联系人绑联系人",
            ),
            (
                "dirty-contact-self",
                &contact_c.id,
                Some(SELF_SUBJECT_ID),
                "脏联系人绑self",
            ),
            (
                "dirty-contact-arch",
                &contact_c.id,
                Some(&matter_arch.id),
                "脏联系人绑归档事项",
            ),
        ];
        for (id, subj, mat, title) in dirty_rows {
            raw.execute(
                "INSERT INTO memory_item(id, subject_id, matter_id, category, title, body, status, row_rev, created_at_ms, updated_at_ms)
                 VALUES(?1, ?2, ?3, 'fact', ?4, 'DIRTY_LEAK_PAYLOAD', 'active', 1, 100, 100)",
                params![id, subj, mat, title],
            )
            .expect("inject dirty row via raw SQL");
        }
    }

    // 4. Verify reads REJECT/EXCLUDE every dirty row across management & dialogue APIs!
    let manage_scopes = [
        ManageScope::SelfGlobal,
        ManageScope::Matter {
            matter_id: matter_a.id.clone(),
        },
        ManageScope::Matter {
            matter_id: matter_b.id.clone(),
        },
        ManageScope::Matter {
            matter_id: contact_c.id.clone(),
        },
        ManageScope::ContactGlobal {
            contact_id: contact_c.id.clone(),
        },
        ManageScope::ContactInMatter {
            contact_id: contact_c.id.clone(),
            matter_id: matter_a.id.clone(),
        },
        ManageScope::ContactInMatter {
            contact_id: contact_c.id.clone(),
            matter_id: matter_b.id.clone(),
        },
        ManageScope::ContactInMatter {
            contact_id: contact_c.id.clone(),
            matter_id: contact_d.id,
        },
        ManageScope::ContactInMatter {
            contact_id: contact_c.id.clone(),
            matter_id: matter_arch.id,
        },
    ];
    for scope in &manage_scopes {
        let page = store
            .list_items(&ManageItemQuery {
                scope: scope.clone(),
                search_query: String::new(),
                include_muted: true,
                include_archived: false,
                page: PageRequest::default(),
            })
            .expect("manage list");
        for row in &page.items {
            assert!(
                !row.id.starts_with("dirty-"),
                "dirty row '{}' leaked in manage scope {scope:?}",
                row.id
            );
        }
    }

    // Even with include_archived = true, structurally dirty rows (1..6) MUST NEVER be readable!
    for dirty_id in [
        "dirty-self-matter",
        "dirty-matter-null",
        "dirty-matter-wrong",
        "dirty-matter-contact",
        "dirty-contact-contact",
        "dirty-contact-self",
    ] {
        for scope in &manage_scopes {
            assert!(
                store
                    .get_item(scope, dirty_id, true)
                    .expect("get dirty")
                    .is_none(),
                "dirty row '{dirty_id}' leaked via get_item in {scope:?}"
            );
        }
    }

    // Dialogue queries MUST exclude all 7 dirty rows and strictly isolate Matter A vs Matter B vs Global.
    let dlg_b = store
        .list_dialogue_candidates(&DialogueCandidateQuery {
            scope: DialogueScope::MatterAndGlobal {
                matter_id: matter_b.id.clone(),
            },
            search_query: String::new(),
            page: PageRequest::default(),
        })
        .expect("dialogue B+Global");
    let dlg_b_ids: Vec<&str> =
        dlg_b.items.iter().map(|i| i.id.as_str()).collect();
    assert!(dlg_b_ids.contains(&item_b.id.as_str()));
    assert!(dlg_b_ids.contains(&self_item.id.as_str()));
    assert!(dlg_b_ids.contains(&contact_c_global.id.as_str()));
    assert!(!dlg_b_ids.contains(&item_a.id.as_str()));
    assert!(!dlg_b_ids.contains(&contact_c_in_a.id.as_str()));
    assert!(dlg_b_ids.iter().all(|id| !id.starts_with("dirty-")));

    let dlg_global = store
        .list_dialogue_candidates(&DialogueCandidateQuery {
            scope: DialogueScope::Global,
            search_query: String::new(),
            page: PageRequest::default(),
        })
        .expect("dialogue global");
    let dlg_global_ids: Vec<&str> =
        dlg_global.items.iter().map(|i| i.id.as_str()).collect();
    assert!(dlg_global_ids.contains(&self_item.id.as_str()));
    assert!(dlg_global_ids.contains(&contact_c_global.id.as_str()));
    assert!(!dlg_global_ids.contains(&item_a.id.as_str()));
    assert!(!dlg_global_ids.contains(&item_b.id.as_str()));
    assert!(!dlg_global_ids.contains(&contact_c_in_a.id.as_str()));
    assert!(dlg_global_ids.iter().all(|id| !id.starts_with("dirty-")));

    // Forged / cross-scope ID lookups must NEVER leak item detail, history, or dialogue preview.
    let scope_b = ManageScope::Matter {
        matter_id: matter_b.id.clone(),
    };
    assert!(
        store
            .get_item(&scope_b, &item_a.id, true)
            .expect("cross-scope get_item")
            .is_none()
    );
    assert!(matches!(
        store.list_item_history(&scope_b, &item_a.id, true),
        Err(MemoryError::NotFound)
    ));
    assert!(
        store
            .get_dialogue_item(
                &DialogueScope::Matter {
                    matter_id: matter_b.id.clone()
                },
                &item_a.id
            )
            .expect("cross-scope dialogue get")
            .is_none()
    );
    let preview = store
        .resolve_dialogue_preview(
            &DialogueScope::MatterAndGlobal {
                matter_id: matter_b.id,
            },
            &[
                PreviewSelectionRef {
                    item_id: item_a.id.clone(),
                    expected_rev: item_a.row_rev,
                },
                PreviewSelectionRef {
                    item_id: "dirty-matter-wrong".to_owned(),
                    expected_rev: 1,
                },
                PreviewSelectionRef {
                    item_id: item_b.id.clone(),
                    expected_rev: item_b.row_rev,
                },
            ],
        )
        .expect("resolve preview");
    assert_eq!(preview.items.len(), 3);
    assert_eq!(
        preview.items[0],
        PreviewItemStatus::Unavailable { item_id: item_a.id }
    );
    assert_eq!(
        preview.items[1],
        PreviewItemStatus::Unavailable {
            item_id: "dirty-matter-wrong".to_owned(),
        }
    );
    assert!(matches!(
        &preview.items[2],
        PreviewItemStatus::Valid(it) if it.id == item_b.id
    ));

    // Archiving Matter A hides Matter A's items and Contact C's Matter-A items from default & dialogue reads.
    store
        .archive_subject(&matter_a.id, 1)
        .expect("archive matter A");
    assert_eq!(
        store
            .list_items(&ManageItemQuery {
                scope: ManageScope::Matter {
                    matter_id: matter_a.id.clone(),
                },
                search_query: String::new(),
                include_muted: true,
                include_archived: false,
                page: PageRequest::default(),
            })
            .expect("list archived matter default")
            .items,
        Vec::new()
    );
    assert_eq!(
        store
            .list_dialogue_candidates(&DialogueCandidateQuery {
                scope: DialogueScope::Matter {
                    matter_id: matter_a.id.clone(),
                },
                search_query: String::new(),
                page: PageRequest::default(),
            })
            .expect("dialogue archived matter")
            .items,
        Vec::new()
    );
    assert!(
        store
            .get_item(
                &ManageScope::ContactInMatter {
                    contact_id: contact_c.id,
                    matter_id: matter_a.id,
                },
                &contact_c_in_a.id,
                false,
            )
            .expect("contact in archived matter default")
            .is_none()
    );
}

#[test]
fn dm10_manage_scope_matter_excludes_contact_in_matter_while_dialogue_aggregates()
 {
    let dir = ScratchDir::new("dm10-matter-manage-boundary");
    let db_path = dir.path(MEMORY_DB_FILENAME);
    let mut store = MemoryStore::open(&db_path).expect("open store");

    let matter_a = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾一期".to_owned(),
            contact_org: None,
        })
        .expect("matter A");
    let matter_b = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "星辰二期".to_owned(),
            contact_org: None,
        })
        .expect("matter B");
    let contact_c = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Contact,
            name: "张三".to_owned(),
            contact_org: Some("青禾客户".to_owned()),
        })
        .expect("contact C");

    let self_item = store
        .create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Preference,
            title: "默认输出风格".to_owned(),
            body: "先给结论".to_owned(),
        })
        .expect("self item");
    let matter_a_own_1 = store
        .create_item(CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Fact,
            title: "青禾自身条款1".to_owned(),
            body: "32万含税".to_owned(),
        })
        .expect("matter A own 1");
    let matter_a_own_2 = store
        .create_item(CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Fact,
            title: "青禾自身条款2".to_owned(),
            body: "分两期结算".to_owned(),
        })
        .expect("matter A own 2");
    let matter_a_own_3 = store
        .create_item(CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Redline,
            title: "青禾自身红线3".to_owned(),
            body: "禁止口头变更".to_owned(),
        })
        .expect("matter A own 3");

    let contact_c_in_a_1 = store
        .create_item(CreateItemInput {
            subject_id: contact_c.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Note,
            title: "联系人青禾对账备注".to_owned(),
            body: "周三发对账单 v1".to_owned(),
        })
        .expect("contact C in A 1");
    let scope_c_in_a = ManageScope::ContactInMatter {
        contact_id: contact_c.id.clone(),
        matter_id: matter_a.id.clone(),
    };
    // Edit once so C-in-A has rev=2 and real history that Matter(A) must neither read nor mutate.
    let contact_c_in_a_1 = store
        .update_item(UpdateItemInput {
            scope: scope_c_in_a.clone(),
            item_id: contact_c_in_a_1.id,
            expected_rev: 1,
            category: MemoryCategory::Note,
            title: "联系人青禾对账备注".to_owned(),
            body: "周三发对账单 v2".to_owned(),
        })
        .expect("edit contact C in A 1");
    assert_eq!(contact_c_in_a_1.row_rev, 2);

    let contact_c_in_a_2 = store
        .create_item(CreateItemInput {
            subject_id: contact_c.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Preference,
            title: "联系人青禾沟通节奏".to_owned(),
            body: "周五下午同步".to_owned(),
        })
        .expect("contact C in A 2");
    let contact_c_global = store
        .create_item(CreateItemInput {
            subject_id: contact_c.id.clone(),
            matter_id: None,
            category: MemoryCategory::Preference,
            title: "联系人全局偏好".to_owned(),
            body: "邮件抄送财务".to_owned(),
        })
        .expect("contact C global");
    let matter_b_own = store
        .create_item(CreateItemInput {
            subject_id: matter_b.id.clone(),
            matter_id: Some(matter_b.id),
            category: MemoryCategory::Fact,
            title: "星辰预算".to_owned(),
            body: "80万".to_owned(),
        })
        .expect("matter B own");

    // Place C-in-A rows strictly ahead of Matter-A-owned rows in updated_at_ms DESC order
    // so pagination proves SQL filters C-in-A BEFORE LIMIT/OFFSET (never stealing page slots).
    {
        let raw = open_raw_sqlite(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        for (id, ts) in [
            (matter_a_own_1.id.as_str(), 1_700_000_001_000_i64),
            (matter_a_own_2.id.as_str(), 1_700_000_002_000_i64),
            (matter_a_own_3.id.as_str(), 1_700_000_003_000_i64),
            (contact_c_in_a_1.id.as_str(), 1_700_000_010_000_i64),
            (contact_c_in_a_2.id.as_str(), 1_700_000_020_000_i64),
        ] {
            raw.execute(
                "UPDATE memory_item SET updated_at_ms = ?1 WHERE id = ?2",
                params![ts, id],
            )
            .expect("set deterministic updated_at_ms");
        }
    }

    let scope_matter_a = ManageScope::Matter {
        matter_id: matter_a.id.clone(),
    };

    // 1. ManageScope::Matter(A) list & search return ONLY Matter-A-owned rows.
    let list_a = store
        .list_items(&ManageItemQuery {
            scope: scope_matter_a.clone(),
            search_query: String::new(),
            include_muted: true,
            include_archived: true,
            page: PageRequest::default(),
        })
        .expect("list ManageScope::Matter(A)");
    let list_a_ids: Vec<&str> =
        list_a.items.iter().map(|it| it.id.as_str()).collect();
    assert_eq!(
        list_a_ids,
        vec![
            matter_a_own_3.id.as_str(),
            matter_a_own_2.id.as_str(),
            matter_a_own_1.id.as_str(),
        ],
        "ManageScope::Matter(A) must return only Matter A's own items, never Contact C in A"
    );
    assert!(list_a.items.iter().all(|it| {
        it.subject_id == matter_a.id && it.subject_kind == SubjectKind::Matter
    }));

    let search_c_in_a_via_matter = store
        .list_items(&ManageItemQuery {
            scope: scope_matter_a.clone(),
            search_query: "周三发对账单".to_owned(),
            include_muted: true,
            include_archived: true,
            page: PageRequest::default(),
        })
        .expect("search C-in-A under Matter(A)");
    assert_eq!(search_c_in_a_via_matter.items, Vec::new());

    // 2. ManageScope::Matter(A) pagination filters C-in-A in SQL BEFORE LIMIT/OFFSET.
    let page1 = store
        .list_items(&ManageItemQuery {
            scope: scope_matter_a.clone(),
            search_query: String::new(),
            include_muted: false,
            include_archived: false,
            page: PageRequest {
                limit: 2,
                offset: 0,
            },
        })
        .expect("page 1 Matter(A)");
    assert_eq!(
        page1
            .items
            .iter()
            .map(|it| it.id.as_str())
            .collect::<Vec<_>>(),
        vec![matter_a_own_3.id.as_str(), matter_a_own_2.id.as_str()],
        "newer C-in-A rows must not consume LIMIT slots or appear in page 1"
    );
    assert!(page1.has_more);

    let page2 = store
        .list_items(&ManageItemQuery {
            scope: scope_matter_a.clone(),
            search_query: String::new(),
            include_muted: false,
            include_archived: false,
            page: PageRequest {
                limit: 2,
                offset: 2,
            },
        })
        .expect("page 2 Matter(A)");
    assert_eq!(
        page2
            .items
            .iter()
            .map(|it| it.id.as_str())
            .collect::<Vec<_>>(),
        vec![matter_a_own_1.id.as_str()]
    );
    assert!(!page2.has_more);

    // 3. ManageScope::Matter(A) rejects C-in-A (plus C-global & Matter B) on detail & history.
    for forbidden_id in [
        contact_c_in_a_1.id.as_str(),
        contact_c_in_a_2.id.as_str(),
        contact_c_global.id.as_str(),
        matter_b_own.id.as_str(),
        self_item.id.as_str(),
    ] {
        for include_archived in [false, true] {
            assert!(
                store
                    .get_item(&scope_matter_a, forbidden_id, include_archived)
                    .expect("get forbidden under Matter(A)")
                    .is_none(),
                "ManageScope::Matter(A) leaked detail for '{forbidden_id}' (include_archived={include_archived})"
            );
            assert!(
                matches!(
                    store.list_item_history(
                        &scope_matter_a,
                        forbidden_id,
                        include_archived
                    ),
                    Err(MemoryError::NotFound)
                ),
                "ManageScope::Matter(A) leaked history for '{forbidden_id}' (include_archived={include_archived})"
            );
        }
    }

    // 4. ManageScope::Matter(A) rejects edit, pause/resume, and forget on C-in-A.
    assert!(matches!(
        store.update_item(UpdateItemInput {
            scope: scope_matter_a.clone(),
            item_id: contact_c_in_a_1.id.clone(),
            expected_rev: contact_c_in_a_1.row_rev,
            category: MemoryCategory::Fact,
            title: "越权篡改".to_owned(),
            body: "不得写入".to_owned(),
        }),
        Err(MemoryError::NotFound)
    ));
    assert!(matches!(
        store.set_item_status(SetItemStatusInput {
            scope: scope_matter_a.clone(),
            item_id: contact_c_in_a_1.id.clone(),
            expected_rev: contact_c_in_a_1.row_rev,
            status: MemoryStatus::Muted,
        }),
        Err(MemoryError::NotFound)
    ));
    assert!(matches!(
        store.set_item_status(SetItemStatusInput {
            scope: scope_matter_a.clone(),
            item_id: contact_c_in_a_1.id.clone(),
            expected_rev: contact_c_in_a_1.row_rev,
            status: MemoryStatus::Active,
        }),
        Err(MemoryError::NotFound)
    ));
    assert!(matches!(
        store.forget_item(ForgetItemInput {
            scope: scope_matter_a.clone(),
            item_id: contact_c_in_a_1.id.clone(),
            expected_rev: contact_c_in_a_1.row_rev,
            include_archived: false,
        }),
        Err(MemoryError::NotFound)
    ));
    assert!(matches!(
        store.forget_item(ForgetItemInput {
            scope: scope_matter_a,
            item_id: contact_c_in_a_1.id.clone(),
            expected_rev: contact_c_in_a_1.row_rev,
            include_archived: true,
        }),
        Err(MemoryError::NotFound)
    ));

    // 5. After all rejections, C-in-A text, rev, status, and history remain 100% intact
    //    via ManageScope::ContactInMatter (and ContactGlobal remains isolated).
    let intact = store
        .get_item(&scope_c_in_a, &contact_c_in_a_1.id, false)
        .expect("get C-in-A via ContactInMatter")
        .expect("C-in-A item must remain intact");
    assert_eq!(intact.title, "联系人青禾对账备注");
    assert_eq!(intact.body, "周三发对账单 v2");
    assert_eq!(intact.row_rev, 2);
    assert_eq!(intact.status, MemoryStatus::Active);

    let intact_hist = store
        .list_item_history(&scope_c_in_a, &contact_c_in_a_1.id, false)
        .expect("history C-in-A via ContactInMatter");
    assert_eq!(intact_hist.len(), 1);
    assert_eq!(intact_hist[0].row_rev, 1);
    assert_eq!(intact_hist[0].prev_body, "周三发对账单 v1");

    let list_c_in_a = store
        .list_items(&ManageItemQuery {
            scope: scope_c_in_a.clone(),
            search_query: String::new(),
            include_muted: true,
            include_archived: false,
            page: PageRequest::default(),
        })
        .expect("list ContactInMatter");
    assert_eq!(
        list_c_in_a
            .items
            .iter()
            .map(|it| it.id.as_str())
            .collect::<Vec<_>>(),
        vec![contact_c_in_a_2.id.as_str(), contact_c_in_a_1.id.as_str()]
    );
    assert!(
        store
            .get_item(&scope_c_in_a, &matter_a_own_1.id, true)
            .expect("ContactInMatter rejects Matter-owned item")
            .is_none()
    );

    let list_c_global = store
        .list_items(&ManageItemQuery {
            scope: ManageScope::ContactGlobal {
                contact_id: contact_c.id,
            },
            search_query: String::new(),
            include_muted: true,
            include_archived: false,
            page: PageRequest::default(),
        })
        .expect("list ContactGlobal");
    assert_eq!(
        list_c_global
            .items
            .iter()
            .map(|it| it.id.as_str())
            .collect::<Vec<_>>(),
        vec![contact_c_global.id.as_str()]
    );

    // 6. DialogueScope::Matter(A) and MatterAndGlobal(A) STILL aggregate C-in-A!
    let dlg_matter_a = store
        .list_dialogue_candidates(&DialogueCandidateQuery {
            scope: DialogueScope::Matter {
                matter_id: matter_a.id.clone(),
            },
            search_query: String::new(),
            page: PageRequest::default(),
        })
        .expect("dialogue Matter(A)");
    let dlg_matter_a_ids: Vec<&str> =
        dlg_matter_a.items.iter().map(|it| it.id.as_str()).collect();
    assert_eq!(dlg_matter_a_ids.len(), 5);
    assert!(dlg_matter_a_ids.contains(&matter_a_own_1.id.as_str()));
    assert!(dlg_matter_a_ids.contains(&matter_a_own_2.id.as_str()));
    assert!(dlg_matter_a_ids.contains(&matter_a_own_3.id.as_str()));
    assert!(dlg_matter_a_ids.contains(&contact_c_in_a_1.id.as_str()));
    assert!(dlg_matter_a_ids.contains(&contact_c_in_a_2.id.as_str()));
    assert!(!dlg_matter_a_ids.contains(&contact_c_global.id.as_str()));
    assert!(!dlg_matter_a_ids.contains(&self_item.id.as_str()));
    assert!(!dlg_matter_a_ids.contains(&matter_b_own.id.as_str()));

    let dlg_matter_a_and_global = store
        .list_dialogue_candidates(&DialogueCandidateQuery {
            scope: DialogueScope::MatterAndGlobal {
                matter_id: matter_a.id.clone(),
            },
            search_query: String::new(),
            page: PageRequest::default(),
        })
        .expect("dialogue MatterAndGlobal(A)");
    let dlg_ag_ids: Vec<&str> = dlg_matter_a_and_global
        .items
        .iter()
        .map(|it| it.id.as_str())
        .collect();
    assert_eq!(dlg_ag_ids.len(), 7);
    assert!(dlg_ag_ids.contains(&matter_a_own_1.id.as_str()));
    assert!(dlg_ag_ids.contains(&contact_c_in_a_1.id.as_str()));
    assert!(dlg_ag_ids.contains(&contact_c_in_a_2.id.as_str()));
    assert!(dlg_ag_ids.contains(&contact_c_global.id.as_str()));
    assert!(dlg_ag_ids.contains(&self_item.id.as_str()));
    assert!(!dlg_ag_ids.contains(&matter_b_own.id.as_str()));

    assert!(
        store
            .get_dialogue_item(
                &DialogueScope::Matter {
                    matter_id: matter_a.id.clone(),
                },
                &contact_c_in_a_1.id,
            )
            .expect("dialogue get C-in-A under Matter(A)")
            .is_some()
    );
    assert!(
        store
            .get_dialogue_item(
                &DialogueScope::MatterAndGlobal {
                    matter_id: matter_a.id.clone(),
                },
                &contact_c_in_a_1.id,
            )
            .expect("dialogue get C-in-A under MatterAndGlobal(A)")
            .is_some()
    );
    let preview_a = store
        .resolve_dialogue_preview(
            &DialogueScope::Matter {
                matter_id: matter_a.id,
            },
            &[
                PreviewSelectionRef {
                    item_id: matter_a_own_1.id.clone(),
                    expected_rev: matter_a_own_1.row_rev,
                },
                PreviewSelectionRef {
                    item_id: contact_c_in_a_1.id.clone(),
                    expected_rev: contact_c_in_a_1.row_rev,
                },
            ],
        )
        .expect("preview Matter(A)");
    assert_eq!(preview_a.items.len(), 2);
    assert!(matches!(
        &preview_a.items[0],
        PreviewItemStatus::Valid(it) if it.id == matter_a_own_1.id
    ));
    assert!(matches!(
        &preview_a.items[1],
        PreviewItemStatus::Valid(it) if it.id == contact_c_in_a_1.id
    ));
}

#[test]
fn dm11_optimistic_concurrency_and_no_upsert_or_duplicate_history() {
    let dir = ScratchDir::new("dm11");
    let db_path = dir.path(MEMORY_DB_FILENAME);
    let mut store = MemoryStore::open(&db_path).expect("open store");

    let matter = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾一期".to_owned(),
            contact_org: None,
        })
        .expect("create matter");
    let scope = ManageScope::Matter {
        matter_id: matter.id.clone(),
    };

    // Subject optimistic concurrency.
    let renamed = store
        .update_subject(UpdateSubjectInput {
            subject_id: matter.id.clone(),
            expected_rev: 1,
            name: "青禾一期-已核".to_owned(),
            contact_org: None,
        })
        .expect("rename matter");
    assert_eq!(renamed.row_rev, 2);
    assert!(matches!(
        store.update_subject(UpdateSubjectInput {
            subject_id: matter.id.clone(),
            expected_rev: 1,
            name: "过期覆盖".to_owned(),
            contact_org: None,
        }),
        Err(MemoryError::Conflict {
            expected_rev: 1,
            current_rev: 2,
        })
    ));

    // Two readers observe item at row_rev = 1.
    let item = store
        .create_item(CreateItemInput {
            subject_id: matter.id.clone(),
            matter_id: Some(matter.id),
            category: MemoryCategory::Fact,
            title: "正式报价".to_owned(),
            body: "32万".to_owned(),
        })
        .expect("create item");
    let reader_a = store
        .get_item(&scope, &item.id, false)
        .expect("reader A")
        .expect("present");
    let reader_b = store
        .get_item(&scope, &item.id, false)
        .expect("reader B")
        .expect("present");
    assert_eq!(reader_a.row_rev, 1);
    assert_eq!(reader_b.row_rev, 1);

    // Writer A updates rev 1 -> 2.
    let after_a = store
        .update_item(UpdateItemInput {
            scope: scope.clone(),
            item_id: reader_a.id.clone(),
            expected_rev: reader_a.row_rev,
            category: MemoryCategory::Fact,
            title: "正式报价".to_owned(),
            body: "33万".to_owned(),
        })
        .expect("writer A succeeds");
    assert_eq!(after_a.row_rev, 2);

    // Writer B with stale rev = 1 gets Conflict on edit, pause, and forget.
    assert!(matches!(
        store.update_item(UpdateItemInput {
            scope: scope.clone(),
            item_id: reader_b.id.clone(),
            expected_rev: reader_b.row_rev,
            category: MemoryCategory::Fact,
            title: "正式报价".to_owned(),
            body: "31万".to_owned(),
        }),
        Err(MemoryError::Conflict {
            expected_rev: 1,
            current_rev: 2,
        })
    ));
    assert!(matches!(
        store.set_item_status(SetItemStatusInput {
            scope: scope.clone(),
            item_id: reader_b.id.clone(),
            expected_rev: reader_b.row_rev,
            status: MemoryStatus::Muted,
        }),
        Err(MemoryError::Conflict {
            expected_rev: 1,
            current_rev: 2,
        })
    ));
    assert!(matches!(
        store.forget_item(ForgetItemInput {
            scope: scope.clone(),
            item_id: reader_b.id.clone(),
            expected_rev: reader_b.row_rev,
            include_archived: false,
        }),
        Err(MemoryError::Conflict {
            expected_rev: 1,
            current_rev: 2,
        })
    ));

    // A's value and single history row are untouched.
    let current = store
        .get_item(&scope, &item.id, false)
        .expect("get current")
        .expect("still present");
    assert_eq!(current.body, "33万");
    assert_eq!(current.row_rev, 2);
    assert_eq!(current.status, MemoryStatus::Active);
    let hist = store
        .list_item_history(&scope, &item.id, false)
        .expect("history");
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].prev_body, "32万");

    // Status toggle bumps rev without duplicating body into memory_history.
    let paused = store
        .set_item_status(SetItemStatusInput {
            scope: scope.clone(),
            item_id: item.id.clone(),
            expected_rev: 2,
            status: MemoryStatus::Muted,
        })
        .expect("pause");
    assert_eq!(paused.row_rev, 3);
    let resumed = store
        .set_item_status(SetItemStatusInput {
            scope: scope.clone(),
            item_id: item.id.clone(),
            expected_rev: 3,
            status: MemoryStatus::Active,
        })
        .expect("resume");
    assert_eq!(resumed.row_rev, 4);
    assert_eq!(
        store
            .list_item_history(&scope, &item.id, false)
            .expect("history after toggles")
            .len(),
        1
    );

    // Forget and retry forgotten item ID -> NotFound, never upserted/recreated.
    store
        .forget_item(ForgetItemInput {
            scope: scope.clone(),
            item_id: item.id.clone(),
            expected_rev: 4,
            include_archived: false,
        })
        .expect("forget");

    assert!(matches!(
        store.update_item(UpdateItemInput {
            scope: scope.clone(),
            item_id: item.id.clone(),
            expected_rev: 4,
            category: MemoryCategory::Fact,
            title: "复活尝试".to_owned(),
            body: "禁止复活".to_owned(),
        }),
        Err(MemoryError::NotFound)
    ));
    assert!(matches!(
        store.set_item_status(SetItemStatusInput {
            scope: scope.clone(),
            item_id: item.id.clone(),
            expected_rev: 4,
            status: MemoryStatus::Active,
        }),
        Err(MemoryError::NotFound)
    ));
    assert!(matches!(
        store.forget_item(ForgetItemInput {
            scope: scope.clone(),
            item_id: item.id.clone(),
            expected_rev: 4,
            include_archived: false,
        }),
        Err(MemoryError::NotFound)
    ));
    assert!(
        store
            .get_item(&scope, &item.id, true)
            .expect("still deleted")
            .is_none()
    );
}

#[test]
fn dm12_parameterized_like_search_escaping_pagination_and_scope() {
    let dir = ScratchDir::new("dm12-like");
    let db_path = dir.path(MEMORY_DB_FILENAME);
    let mut store = MemoryStore::open(&db_path).expect("open store");

    let matter_a = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾一期".to_owned(),
            contact_org: None,
        })
        .expect("matter A");
    let matter_b = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "星辰二期".to_owned(),
            contact_org: None,
        })
        .expect("matter B");

    let target = store
        .create_item(CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Fact,
            title: "青禾一期含税报价".to_owned(),
            body: r"税率 6%，注意 !%_ 和反斜线 \ 符号".to_owned(),
        })
        .expect("target item");
    let distractor_pct = store
        .create_item(CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Note,
            title: "青禾参考".to_owned(),
            body: "税率 600 与 aXb 普通文本".to_owned(),
        })
        .expect("distractor");
    let body_only = store
        .create_item(CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Note,
            title: "无关键词标题".to_owned(),
            body: "正文唯一片段: a_b_exact".to_owned(),
        })
        .expect("body only A");
    let muted_match = store
        .create_item(CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Fact,
            title: "青禾一期含税报价(旧暂停)".to_owned(),
            body: "税率 6%".to_owned(),
        })
        .expect("muted item");
    store
        .set_item_status(SetItemStatusInput {
            scope: ManageScope::Matter {
                matter_id: matter_a.id.clone(),
            },
            item_id: muted_match.id,
            expected_rev: 1,
            status: MemoryStatus::Muted,
        })
        .expect("mute item");

    // Identical content in Matter B MUST NOT leak into Matter A searches.
    store
        .create_item(CreateItemInput {
            subject_id: matter_b.id.clone(),
            matter_id: Some(matter_b.id),
            category: MemoryCategory::Fact,
            title: "青禾一期含税报价".to_owned(),
            body: r"税率 6% !%_ \ a_b_exact".to_owned(),
        })
        .expect("matter B twin");

    let scope_a = ManageScope::Matter {
        matter_id: matter_a.id.clone(),
    };
    let search_ids = |store: &MemoryStore, q: &str| -> Vec<String> {
        store
            .list_items(&ManageItemQuery {
                scope: scope_a.clone(),
                search_query: q.to_owned(),
                include_muted: false,
                include_archived: false,
                page: PageRequest::default(),
            })
            .expect("search")
            .items
            .into_iter()
            .map(|i| i.id)
            .collect()
    };

    // CJK substrings match literally within scope A (excluding muted & Matter B).
    let q_qing = search_ids(&store, "青");
    assert_eq!(q_qing.len(), 2);
    assert!(q_qing.contains(&target.id));
    assert!(q_qing.contains(&distractor_pct.id));

    let q_qinghe = search_ids(&store, "青禾");
    assert_eq!(q_qinghe.len(), 2);

    assert_eq!(search_ids(&store, "含税报价"), vec![target.id.clone()]);

    // Escaped special chars match literally (NOT as SQL LIKE wildcards!).
    assert_eq!(search_ids(&store, "税率 6%"), vec![target.id.clone()]);
    assert_eq!(search_ids(&store, "%"), vec![target.id.clone()]);
    assert_eq!(search_ids(&store, "!"), vec![target.id.clone()]);
    assert_eq!(search_ids(&store, r"\"), vec![target.id.clone()]);
    assert_eq!(search_ids(&store, "a_b"), vec![body_only.id.clone()]);
    assert_eq!(search_ids(&store, "!%_"), vec![target.id.clone()]);

    // Verify `_` does not match `aXb`!
    let q_underscore = search_ids(&store, "_");
    assert!(q_underscore.contains(&target.id));
    assert!(q_underscore.contains(&body_only.id));
    assert!(!q_underscore.contains(&distractor_pct.id));

    // Body-only match in Matter B never leaks into Matter A dialogue candidates either.
    let dlg_a = store
        .list_dialogue_candidates(&DialogueCandidateQuery {
            scope: DialogueScope::Matter {
                matter_id: matter_a.id,
            },
            search_query: "a_b_exact".to_owned(),
            page: PageRequest::default(),
        })
        .expect("dialogue search A");
    assert_eq!(dlg_a.items.len(), 1);
    assert_eq!(dlg_a.items[0].id, body_only.id);

    // Stable pagination on empty query: updated_at_ms DESC, id ASC, muted hidden by default.
    let matter_page = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "分页事项".to_owned(),
            contact_org: None,
        })
        .expect("matter page");
    {
        let raw = open_raw_sqlite(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        for idx in 0..25_u32 {
            // Deliberately create tied updated_at_ms groups to verify `id ASC` tie-breaking.
            let ts = 1_700_000_000_000_i64 + i64::from(idx / 5);
            let id = format!("mem-page-{idx:02}");
            raw.execute(
                "INSERT INTO memory_item(id, subject_id, matter_id, category, title, body, status, row_rev, created_at_ms, updated_at_ms)
                 VALUES(?1, ?2, ?2, 'note', ?3, 'body', 'active', 1, ?4, ?4)",
                params![id, matter_page.id, format!("条目 {idx:02}"), ts],
            )
            .expect("insert page row");
        }
        raw.execute(
            "INSERT INTO memory_item(id, subject_id, matter_id, category, title, body, status, row_rev, created_at_ms, updated_at_ms)
             VALUES('mem-page-muted', ?1, ?1, 'note', '暂停条目', 'body', 'muted', 1, 9999999999999, 9999999999999)",
            params![matter_page.id],
        )
        .expect("insert muted row");
    }

    let mut collected = Vec::new();
    let mut offset = 0;
    let mut pages = 0;
    loop {
        let page = store
            .list_items(&ManageItemQuery {
                scope: ManageScope::Matter {
                    matter_id: matter_page.id.clone(),
                },
                search_query: "   ".to_owned(),
                include_muted: false,
                include_archived: false,
                page: PageRequest { limit: 7, offset },
            })
            .expect("fetch page");
        pages += 1;
        collected.extend(page.items);
        if !page.has_more {
            break;
        }
        offset += 7;
    }
    assert_eq!(pages, 4);
    assert_eq!(collected.len(), 25);
    assert!(collected.iter().all(|it| it.id != "mem-page-muted"));
    for pair in collected.windows(2) {
        let ord = pair[1]
            .updated_at_ms
            .cmp(&pair[0].updated_at_ms)
            .then_with(|| pair[0].id.cmp(&pair[1].id));
        assert!(
            ord.is_lt(),
            "unstable pagination order between {:?} and {:?}",
            pair[0].id,
            pair[1].id
        );
    }
}

fn run_dm12_timing_configs(configs: &[(&str, usize, usize)]) {
    fn p95_ms(samples_us: &mut [u128]) -> f64 {
        samples_us.sort_unstable();
        let idx = (samples_us.len() * 95).div_ceil(100).saturating_sub(1);
        samples_us[idx] as f64 / 1000.0
    }

    const ITERATIONS: usize = 30;
    for &(label, total_rows, body_chars) in configs {
        let dir = ScratchDir::new(label);
        let db_path = dir.path(MEMORY_DB_FILENAME);
        let mut store = MemoryStore::open(&db_path).expect("open timing db");
        let matter_a = store
            .create_subject(CreateSubjectInput {
                kind: SubjectKind::Matter,
                name: "青禾一期".to_owned(),
                contact_org: None,
            })
            .expect("matter A");
        let matter_b = store
            .create_subject(CreateSubjectInput {
                kind: SubjectKind::Matter,
                name: "星辰二期".to_owned(),
                contact_org: None,
            })
            .expect("matter B");

        let filler_len = body_chars.saturating_sub(32);
        let filler: String = "常".repeat(filler_len);
        let hit_body = format!("{filler} 税率 6% 含税报价 核对通过");
        let plain_body = format!("{filler} 普通记录 税率 600 无特殊项");

        {
            let mut raw = open_raw_sqlite(
                &db_path,
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            );
            raw.execute_batch("PRAGMA foreign_keys = ON;")
                .expect("fk on");
            let tx = raw.transaction().expect("begin bulk seed");
            {
                let mut stmt = tx
                    .prepare(
                        "INSERT INTO memory_item(id, subject_id, matter_id, category, title, body, status, row_rev, created_at_ms, updated_at_ms)
                         VALUES(?1, ?2, ?2, 'fact', ?3, ?4, 'active', 1, ?5, ?5)",
                    )
                    .expect("prepare seed");
                for i in 0..total_rows {
                    // 80% in matter A, 20% in matter B; 5 exact hits in matter A and 5 in matter B.
                    let in_a = i % 5 != 0;
                    let mid = if in_a { &matter_a.id } else { &matter_b.id };
                    let is_hit = i < 25 && (i % 5 == 0 || i % 5 == 1);
                    let title = if is_hit {
                        format!("青禾一期含税报价-{i:05}")
                    } else {
                        format!("日常会议记录-{i:05}")
                    };
                    let body = if is_hit { &hit_body } else { &plain_body };
                    let ts = 1_700_000_000_000_i64
                        + i64::try_from(i).expect("index fits i64");
                    stmt.execute(params![
                        format!("mem-bench-{i:05}"),
                        mid,
                        title,
                        body,
                        ts
                    ])
                    .expect("insert seed row");
                }
            }
            tx.commit().expect("commit bulk seed");
        }

        let scope = ManageScope::Matter {
            matter_id: matter_a.id.clone(),
        };
        let queries = [
            ("empty_page", "", 20_usize),
            ("cjk_like", "含税报价", 5_usize),
            ("escaped_pct", "6%", 5_usize),
        ];

        let mut summary_parts = Vec::new();
        for (q_name, q_text, expected_len) in queries {
            let mut samples = Vec::with_capacity(ITERATIONS);
            for _ in 0..ITERATIONS {
                let start = Instant::now();
                let page = store
                    .list_items(&ManageItemQuery {
                        scope: scope.clone(),
                        search_query: q_text.to_owned(),
                        include_muted: false,
                        include_archived: false,
                        page: PageRequest {
                            limit: 20,
                            offset: 0,
                        },
                    })
                    .expect("timed query");
                let elapsed_us = start.elapsed().as_micros();
                assert_eq!(
                    page.items.len(),
                    expected_len,
                    "unexpected hit count for {label}/{q_name}"
                );
                assert!(
                    page.items.iter().all(|it| {
                        it.matter_id.as_deref() == Some(matter_a.id.as_str())
                    }),
                    "cross-matter leak detected during {label}/{q_name}"
                );
                samples.push(elapsed_us);
            }
            let p95 = p95_ms(&mut samples);
            summary_parts.push(format!("{q_name}_p95={p95:.2}ms"));
        }
        eprintln!(
            "[DM-12 TIMING] storage_layer_p95 (MemoryStore::list_items) | {label} (rows={total_rows}, body_chars={body_chars}, iters={ITERATIONS}): {}",
            summary_parts.join(", ")
        );
    }
}

#[test]
fn dm12_search_p95_timing_1k_short_and_long() {
    run_dm12_timing_configs(&[
        ("1k_short_200c", 1_000, 200),
        ("1k_long_4000c", 1_000, 4_000),
    ]);
}

#[test]
#[ignore = "heavy 10k-row SQLite timing benchmark; run explicitly with --ignored --nocapture"]
fn dm12_search_p95_timing_10k_short_and_long() {
    run_dm12_timing_configs(&[
        ("10k_short_200c", 10_000, 200),
        ("10k_long_4000c", 10_000, 4_000),
    ]);
}

#[test]
fn dm13_honest_forget_wal_busy_raw_bytes_and_crash_reopen() {
    let dir = ScratchDir::new("dm13");
    let db_path = dir.path(MEMORY_DB_FILENAME);
    let mut store = MemoryStore::open(&db_path).expect("open store");

    let matter = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "遗忘隔离事项".to_owned(),
            contact_org: None,
        })
        .expect("create matter");
    let scope = ManageScope::Matter {
        matter_id: matter.id.clone(),
    };

    // Create item with canary + rare 3-char snippet + two distinct historical values.
    let item = store
        .create_item(CreateItemInput {
            subject_id: matter.id.clone(),
            matter_id: Some(matter.id.clone()),
            category: MemoryCategory::Fact,
            title: "绝密金丝雀".to_owned(),
            body: "HIST_ALPHA_7731 初始内容".to_owned(),
        })
        .expect("create v1");
    let item = store
        .update_item(UpdateItemInput {
            scope: scope.clone(),
            item_id: item.id,
            expected_rev: 1,
            category: MemoryCategory::Fact,
            title: "绝密金丝雀".to_owned(),
            body: "HIST_BETA_8842 中间内容".to_owned(),
        })
        .expect("edit v2");
    let item = store
        .update_item(UpdateItemInput {
            scope: scope.clone(),
            item_id: item.id,
            expected_rev: 2,
            category: MemoryCategory::Fact,
            title: "绝密金丝雀".to_owned(),
            body: "CANARY_FORGET_9917 翃飍靐 终版".to_owned(),
        })
        .expect("edit v3");

    // 1. Pre-commit failure / rollback: wrong expected_rev leaves item & history intact.
    assert!(matches!(
        store.forget_item(ForgetItemInput {
            scope: scope.clone(),
            item_id: item.id.clone(),
            expected_rev: 1,
            include_archived: false,
        }),
        Err(MemoryError::Conflict {
            expected_rev: 1,
            current_rev: 3,
        })
    ));
    assert!(
        store
            .get_item(&scope, &item.id, false)
            .expect("item still exists")
            .is_some()
    );

    // 2. Open a 2nd read connection holding an active WAL read snapshot!
    let reader = open_raw_sqlite(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    );
    reader
        .execute_batch("BEGIN; SELECT COUNT(*) FROM memory_item;")
        .expect("hold WAL read snapshot");

    // Forget commits logically, but WAL truncate MUST detect busy and honestly report Pending!
    let outcome = store
        .forget_item(ForgetItemInput {
            scope: scope.clone(),
            item_id: item.id.clone(),
            expected_rev: 3,
            include_archived: false,
        })
        .expect("forget commits despite read snapshot");
    assert_eq!(
        outcome.cleanup.state,
        CleanupState::Pending,
        "must honestly report CleanupState::Pending while 2nd reader holds WAL snapshot: {:?}",
        outcome.cleanup
    );
    assert!(
        outcome.cleanup.busy != 0 || outcome.cleanup.wal_bytes > 0,
        "expected busy != 0 or non-empty WAL: {:?}",
        outcome.cleanup
    );
    assert_eq!(
        store.cleanup_status().expect("status").state,
        CleanupState::Pending
    );
    // Logically already gone!
    assert!(
        store
            .get_item(&scope, &item.id, true)
            .expect("get after forget")
            .is_none()
    );

    // Reopening while reader STILL holds snapshot does not replay delete and still reports Pending.
    drop(store);
    let mut store =
        MemoryStore::open(&db_path).expect("reopen while reader active");
    assert!(
        store
            .get_item(&scope, &item.id, true)
            .expect("still deleted on reopen")
            .is_none()
    );
    assert_eq!(
        store.cleanup_status().expect("status while busy").state,
        CleanupState::Pending
    );

    // 3. Release 2nd reader -> retry_cleanup succeeds with (0, 0, 0) & empty/absent WAL!
    drop(reader);
    let cleaned = store.retry_cleanup().expect("retry cleanup after release");
    assert_eq!(cleaned.state, CleanupState::Completed, "{cleaned:?}");
    assert_eq!(cleaned.busy, 0);
    assert_eq!(cleaned.log_frames, 0);
    assert_eq!(cleaned.checkpointed_frames, 0);
    assert_eq!(cleaned.wal_bytes, 0);

    // Raw byte scan of BOTH memory.sqlite AND memory.sqlite-wal: ZERO canary or history bytes!
    assert_no_canary_bytes(
        &db_path,
        &[
            "CANARY_FORGET_9917",
            "翃飍靐",
            "HIST_ALPHA_7731",
            "HIST_BETA_8842",
        ],
    );

    // 4. Post-commit before checkpoint crash/reopen: delete commits while busy, store drops,
    // reader releases, reopen completes cleanup automatically without replaying delete!
    let item2 = store
        .create_item(CreateItemInput {
            subject_id: matter.id.clone(),
            matter_id: Some(matter.id),
            category: MemoryCategory::Fact,
            title: "重启清理验证".to_owned(),
            body: "HIST_REOPEN_4411".to_owned(),
        })
        .expect("create item2");
    let item2 = store
        .update_item(UpdateItemInput {
            scope: scope.clone(),
            item_id: item2.id,
            expected_rev: 1,
            category: MemoryCategory::Fact,
            title: "重启清理验证".to_owned(),
            body: "CANARY_REOPEN_5512".to_owned(),
        })
        .expect("edit item2");

    let reader2 = open_raw_sqlite(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    );
    reader2
        .execute_batch("BEGIN; SELECT COUNT(*) FROM memory_item;")
        .expect("hold snapshot 2");
    let out2 = store
        .forget_item(ForgetItemInput {
            scope: scope.clone(),
            item_id: item2.id.clone(),
            expected_rev: 2,
            include_archived: false,
        })
        .expect("forget item2");
    assert_eq!(out2.cleanup.state, CleanupState::Pending);

    // Simulate shutdown before cleanup, then reader releases, then reopen.
    drop(store);
    drop(reader2);
    let reopened =
        MemoryStore::open(&db_path).expect("reopen completes pending cleanup");
    assert_eq!(
        reopened.cleanup_status().expect("reopen status").state,
        CleanupState::Completed
    );
    assert!(
        reopened
            .get_item(&scope, &item2.id, true)
            .expect("item2 stays deleted")
            .is_none()
    );
    assert_no_canary_bytes(
        &db_path,
        &["CANARY_REOPEN_5512", "HIST_REOPEN_4411"],
    );

    // 5. Post-cleanup reopen stays clean and deleted; also verify a 4000-char overflow-page canary.
    drop(reopened);
    let mut final_store =
        MemoryStore::open(&db_path).expect("final reopen after cleanup");
    assert!(
        final_store
            .get_item(&scope, &item2.id, true)
            .expect("still deleted")
            .is_none()
    );
    let long_body = format!(
        "{}CANARY_OVERFLOW_4K_7788",
        "长".repeat(4_000 - "CANARY_OVERFLOW_4K_7788".len())
    );
    let ManageScope::Matter { ref matter_id } = scope else {
        panic!("expected Matter scope");
    };
    let overflow_item = final_store
        .create_item(CreateItemInput {
            subject_id: matter_id.clone(),
            matter_id: Some(matter_id.clone()),
            category: MemoryCategory::Note,
            title: "溢出页金丝雀".to_owned(),
            body: long_body,
        })
        .expect("create 4000-char overflow item");
    let overflow_forget = final_store
        .forget_item(ForgetItemInput {
            scope: scope.clone(),
            item_id: overflow_item.id,
            expected_rev: 1,
            include_archived: false,
        })
        .expect("forget overflow item");
    assert_eq!(overflow_forget.cleanup.state, CleanupState::Completed);
    assert_no_canary_bytes(&db_path, &["CANARY_OVERFLOW_4K_7788"]);
}

#[test]
fn dm14_safe_file_and_schema_probe_zero_side_effects() {
    let dir = ScratchDir::new("dm14");

    // Place a sibling runtime.sqlite with sentinel bytes and prove it is NEVER touched.
    let runtime_sentinel = dir.path("runtime.sqlite");
    let runtime_bytes = b"RUNTIME_SQLITE_SENTINEL_DO_NOT_TOUCH".to_vec();
    fs::write(&runtime_sentinel, &runtime_bytes)
        .expect("seed runtime sentinel");

    // 1a. Nonexistent file initializes cleanly.
    let fresh_db = dir.path("fresh.sqlite");
    let fresh_store =
        MemoryStore::open(&fresh_db).expect("initialize nonexistent db");
    assert_eq!(
        fresh_store.verify_pragmas().expect("pragmas").journal_mode,
        "wal"
    );
    drop(fresh_store);

    // 1b. Zero-byte empty file initializes cleanly.
    let zero_db = dir.path("zero.sqlite");
    fs::write(&zero_db, b"").expect("create 0-byte file");
    let zero_store =
        MemoryStore::open(&zero_db).expect("initialize 0-byte empty file");
    assert!(
        zero_store
            .get_subject(SELF_SUBJECT_ID, false)
            .expect("get self")
            .is_some()
    );
    drop(zero_store);

    // 1c. Empty SQLite database (user_version = 0, zero objects) initializes cleanly.
    let empty_sqlite_db = dir.path("empty_sqlite.sqlite");
    {
        let raw = open_raw_sqlite(
            &empty_sqlite_db,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        raw.execute_batch("PRAGMA page_size = 4096; VACUUM;")
            .expect("create empty sqlite header");
    }
    let empty_store = MemoryStore::open(&empty_sqlite_db)
        .expect("initialize confirmed empty sqlite db");
    assert!(
        empty_store
            .get_subject(SELF_SUBJECT_ID, false)
            .expect("self seeded")
            .is_some()
    );
    drop(empty_store);

    // 2. user_version = 99 (rollback mode AND WAL mode) -> rejected, ZERO bytes modified, NO -wal/-shm!
    let v99_db = dir.path("v99.sqlite");
    {
        let raw = open_raw_sqlite(
            &v99_db,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        raw.execute_batch(
            "CREATE TABLE future_tbl(id TEXT PRIMARY KEY); PRAGMA user_version = 99;",
        )
        .expect("seed v99");
    }
    let v99_bytes = fs::read(&v99_db).expect("read v99 bytes");
    assert_reject_preserves_bytes_and_sidecars(&v99_db, &v99_bytes, |err| {
        assert!(
            matches!(
                err,
                MemoryError::UnsupportedSchemaVersion {
                    found: 99,
                    expected: MEMORY_SCHEMA_VERSION
                }
            ),
            "unexpected error for v99: {err:?}"
        );
    });

    let v99_wal_db = dir.path("v99_wal.sqlite");
    {
        let raw = open_raw_sqlite(
            &v99_wal_db,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        raw.execute_batch(
            "PRAGMA journal_mode = WAL; CREATE TABLE future_tbl(id TEXT PRIMARY KEY); PRAGMA user_version = 99;",
        )
        .expect("seed v99 wal");
    }
    let v99_wal_bytes = fs::read(&v99_wal_db).expect("read v99 wal bytes");
    assert_reject_preserves_bytes_and_sidecars(
        &v99_wal_db,
        &v99_wal_bytes,
        |err| {
            assert!(
                matches!(
                    err,
                    MemoryError::UnsupportedSchemaVersion {
                        found: 99,
                        expected: MEMORY_SCHEMA_VERSION
                    }
                ),
                "unexpected error for v99 wal: {err:?}"
            );
        },
    );

    // 3. user_version = 0 non-empty DB -> rejected, ZERO bytes modified, NO -wal/-shm!
    let v0_nonempty = dir.path("v0_nonempty.sqlite");
    {
        let raw = open_raw_sqlite(
            &v0_nonempty,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        raw.execute_batch("CREATE TABLE foreign_app(id INTEGER PRIMARY KEY);")
            .expect("seed v0 non-empty");
    }
    let v0_bytes = fs::read(&v0_nonempty).expect("read v0 bytes");
    assert_reject_preserves_bytes_and_sidecars(
        &v0_nonempty,
        &v0_bytes,
        |err| {
            assert!(
                matches!(err, MemoryError::InvalidSchema { .. }),
                "unexpected error for v0 non-empty: {err:?}"
            );
        },
    );

    // 4. Fake user_version = 1 variants -> ALL rejected with ZERO side effects!
    let fake_v1_cases: [(&str, &str); 9] = [
        (
            "fake_v1_missing_table.sqlite",
            "CREATE TABLE memory_subject(id TEXT PRIMARY KEY NOT NULL); PRAGMA user_version = 1;",
        ),
        (
            "fake_v1_missing_col.sqlite",
            "CREATE TABLE memory_subject (
                id TEXT PRIMARY KEY NOT NULL,
                kind TEXT NOT NULL CHECK(kind IN ('self','matter','contact')),
                name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 120),
                archived INTEGER NOT NULL DEFAULT 0 CHECK(archived IN (0,1)),
                row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE memory_item (
                id TEXT PRIMARY KEY NOT NULL,
                subject_id TEXT NOT NULL REFERENCES memory_subject(id) ON DELETE RESTRICT,
                matter_id TEXT REFERENCES memory_subject(id) ON DELETE RESTRICT,
                category TEXT NOT NULL CHECK(category IN ('redline','preference','fact','note')),
                title TEXT NOT NULL CHECK(length(trim(title)) BETWEEN 1 AND 160),
                body TEXT NOT NULL CHECK(length(trim(body)) BETWEEN 1 AND 4000),
                status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','muted')),
                row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE INDEX idx_memory_scope ON memory_item(matter_id,status,updated_at_ms DESC,id);
            CREATE INDEX idx_memory_owner ON memory_item(subject_id,status,updated_at_ms DESC,id);
            CREATE TABLE memory_history (
                item_id TEXT NOT NULL REFERENCES memory_item(id) ON DELETE CASCADE,
                row_rev INTEGER NOT NULL CHECK(row_rev>=1),
                prev_title TEXT NOT NULL,
                prev_body TEXT NOT NULL,
                prev_category TEXT NOT NULL CHECK(prev_category IN ('redline','preference','fact','note')),
                changed_at_ms INTEGER NOT NULL,
                PRIMARY KEY(item_id,row_rev)
            );
            INSERT INTO memory_subject(id,kind,name,created_at_ms,updated_at_ms) VALUES('sub-self','self','self',0,0);
            PRAGMA user_version = 1;",
        ),
        (
            "fake_v1_missing_index.sqlite",
            "CREATE TABLE memory_subject (
                id TEXT PRIMARY KEY NOT NULL,
                kind TEXT NOT NULL CHECK(kind IN ('self','matter','contact')),
                name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 120),
                contact_org TEXT CHECK(contact_org IS NULL OR (kind='contact' AND length(contact_org)<=120)),
                archived INTEGER NOT NULL DEFAULT 0 CHECK(archived IN (0,1)),
                row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL,
                CHECK((kind='self' AND id='sub-self' AND archived=0) OR (kind<>'self' AND id<>'sub-self'))
            );
            CREATE TABLE memory_item (
                id TEXT PRIMARY KEY NOT NULL,
                subject_id TEXT NOT NULL REFERENCES memory_subject(id) ON DELETE RESTRICT,
                matter_id TEXT REFERENCES memory_subject(id) ON DELETE RESTRICT,
                category TEXT NOT NULL CHECK(category IN ('redline','preference','fact','note')),
                title TEXT NOT NULL CHECK(length(trim(title)) BETWEEN 1 AND 160),
                body TEXT NOT NULL CHECK(length(trim(body)) BETWEEN 1 AND 4000),
                status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','muted')),
                row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE INDEX idx_memory_owner ON memory_item(subject_id,status,updated_at_ms DESC,id);
            CREATE TABLE memory_history (
                item_id TEXT NOT NULL REFERENCES memory_item(id) ON DELETE CASCADE,
                row_rev INTEGER NOT NULL CHECK(row_rev>=1),
                prev_title TEXT NOT NULL,
                prev_body TEXT NOT NULL,
                prev_category TEXT NOT NULL CHECK(prev_category IN ('redline','preference','fact','note')),
                changed_at_ms INTEGER NOT NULL,
                PRIMARY KEY(item_id,row_rev)
            );
            INSERT INTO memory_subject(id,kind,name,created_at_ms,updated_at_ms) VALUES('sub-self','self','self',0,0);
            PRAGMA user_version = 1;",
        ),
        (
            "fake_v1_wrong_fk.sqlite",
            "CREATE TABLE memory_subject (
                id TEXT PRIMARY KEY NOT NULL,
                kind TEXT NOT NULL CHECK(kind IN ('self','matter','contact')),
                name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 120),
                contact_org TEXT CHECK(contact_org IS NULL OR (kind='contact' AND length(contact_org)<=120)),
                archived INTEGER NOT NULL DEFAULT 0 CHECK(archived IN (0,1)),
                row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL,
                CHECK((kind='self' AND id='sub-self' AND archived=0) OR (kind<>'self' AND id<>'sub-self'))
            );
            CREATE TABLE memory_item (
                id TEXT PRIMARY KEY NOT NULL,
                subject_id TEXT NOT NULL REFERENCES memory_subject(id) ON DELETE CASCADE,
                matter_id TEXT REFERENCES memory_subject(id) ON DELETE RESTRICT,
                category TEXT NOT NULL CHECK(category IN ('redline','preference','fact','note')),
                title TEXT NOT NULL CHECK(length(trim(title)) BETWEEN 1 AND 160),
                body TEXT NOT NULL CHECK(length(trim(body)) BETWEEN 1 AND 4000),
                status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','muted')),
                row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE INDEX idx_memory_scope ON memory_item(matter_id,status,updated_at_ms DESC,id);
            CREATE INDEX idx_memory_owner ON memory_item(subject_id,status,updated_at_ms DESC,id);
            CREATE TABLE memory_history (
                item_id TEXT NOT NULL REFERENCES memory_item(id) ON DELETE CASCADE,
                row_rev INTEGER NOT NULL CHECK(row_rev>=1),
                prev_title TEXT NOT NULL,
                prev_body TEXT NOT NULL,
                prev_category TEXT NOT NULL CHECK(prev_category IN ('redline','preference','fact','note')),
                changed_at_ms INTEGER NOT NULL,
                PRIMARY KEY(item_id,row_rev)
            );
            INSERT INTO memory_subject(id,kind,name,created_at_ms,updated_at_ms) VALUES('sub-self','self','self',0,0);
            PRAGMA user_version = 1;",
        ),
        (
            "fake_v1_missing_check.sqlite",
            "CREATE TABLE memory_subject (
                id TEXT PRIMARY KEY NOT NULL,
                kind TEXT NOT NULL CHECK(kind IN ('self','matter','contact')),
                name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 120),
                contact_org TEXT CHECK(contact_org IS NULL OR (kind='contact' AND length(contact_org)<=120)),
                archived INTEGER NOT NULL DEFAULT 0 CHECK(archived IN (0,1)),
                row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL,
                CHECK((kind='self' AND id='sub-self' AND archived=0) OR (kind<>'self' AND id<>'sub-self'))
            );
            CREATE TABLE memory_item (
                id TEXT PRIMARY KEY NOT NULL,
                subject_id TEXT NOT NULL REFERENCES memory_subject(id) ON DELETE RESTRICT,
                matter_id TEXT REFERENCES memory_subject(id) ON DELETE RESTRICT,
                category TEXT NOT NULL,
                title TEXT NOT NULL CHECK(length(trim(title)) BETWEEN 1 AND 160),
                body TEXT NOT NULL CHECK(length(trim(body)) BETWEEN 1 AND 4000),
                status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','muted')),
                row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE INDEX idx_memory_scope ON memory_item(matter_id,status,updated_at_ms DESC,id);
            CREATE INDEX idx_memory_owner ON memory_item(subject_id,status,updated_at_ms DESC,id);
            CREATE TABLE memory_history (
                item_id TEXT NOT NULL REFERENCES memory_item(id) ON DELETE CASCADE,
                row_rev INTEGER NOT NULL CHECK(row_rev>=1),
                prev_title TEXT NOT NULL,
                prev_body TEXT NOT NULL,
                prev_category TEXT NOT NULL CHECK(prev_category IN ('redline','preference','fact','note')),
                changed_at_ms INTEGER NOT NULL,
                PRIMARY KEY(item_id,row_rev)
            );
            INSERT INTO memory_subject(id,kind,name,created_at_ms,updated_at_ms) VALUES('sub-self','self','self',0,0);
            PRAGMA user_version = 1;",
        ),
        (
            "fake_v1_missing_self_seed.sqlite",
            "CREATE TABLE memory_subject (
                id TEXT PRIMARY KEY NOT NULL,
                kind TEXT NOT NULL CHECK(kind IN ('self','matter','contact')),
                name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 120),
                contact_org TEXT CHECK(contact_org IS NULL OR (kind='contact' AND length(contact_org)<=120)),
                archived INTEGER NOT NULL DEFAULT 0 CHECK(archived IN (0,1)),
                row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL,
                CHECK((kind='self' AND id='sub-self' AND archived=0) OR (kind<>'self' AND id<>'sub-self'))
            );
            CREATE TABLE memory_item (
                id TEXT PRIMARY KEY NOT NULL,
                subject_id TEXT NOT NULL REFERENCES memory_subject(id) ON DELETE RESTRICT,
                matter_id TEXT REFERENCES memory_subject(id) ON DELETE RESTRICT,
                category TEXT NOT NULL CHECK(category IN ('redline','preference','fact','note')),
                title TEXT NOT NULL CHECK(length(trim(title)) BETWEEN 1 AND 160),
                body TEXT NOT NULL CHECK(length(trim(body)) BETWEEN 1 AND 4000),
                status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','muted')),
                row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE INDEX idx_memory_scope ON memory_item(matter_id,status,updated_at_ms DESC,id);
            CREATE INDEX idx_memory_owner ON memory_item(subject_id,status,updated_at_ms DESC,id);
            CREATE TABLE memory_history (
                item_id TEXT NOT NULL REFERENCES memory_item(id) ON DELETE CASCADE,
                row_rev INTEGER NOT NULL CHECK(row_rev>=1),
                prev_title TEXT NOT NULL,
                prev_body TEXT NOT NULL,
                prev_category TEXT NOT NULL CHECK(prev_category IN ('redline','preference','fact','note')),
                changed_at_ms INTEGER NOT NULL,
                PRIMARY KEY(item_id,row_rev)
            );
            PRAGMA user_version = 1;",
        ),
        (
            "fake_v1_commented_out_check.sqlite",
            "CREATE TABLE memory_subject (
                id TEXT PRIMARY KEY NOT NULL,
                kind TEXT NOT NULL CHECK(kind IN ('self','matter','contact')),
                name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 120),
                contact_org TEXT CHECK(contact_org IS NULL OR (kind='contact' AND length(contact_org)<=120)),
                archived INTEGER NOT NULL DEFAULT 0 CHECK(archived IN (0,1)),
                row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL,
                CHECK((kind='self' AND id='sub-self' AND archived=0) OR (kind<>'self' AND id<>'sub-self'))
            );
            CREATE TABLE memory_item (
                id TEXT PRIMARY KEY NOT NULL,
                subject_id TEXT NOT NULL REFERENCES memory_subject(id) ON DELETE RESTRICT,
                matter_id TEXT REFERENCES memory_subject(id) ON DELETE RESTRICT,
                -- CHECK(category IN ('redline','preference','fact','note'))
                category TEXT NOT NULL,
                title TEXT NOT NULL CHECK(length(trim(title)) BETWEEN 1 AND 160),
                body TEXT NOT NULL CHECK(length(trim(body)) BETWEEN 1 AND 4000),
                /* CHECK(status IN ('active','muted')) */
                status TEXT NOT NULL DEFAULT 'active',
                row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE INDEX idx_memory_scope ON memory_item(matter_id,status,updated_at_ms DESC,id);
            CREATE INDEX idx_memory_owner ON memory_item(subject_id,status,updated_at_ms DESC,id);
            CREATE TABLE memory_history (
                item_id TEXT NOT NULL REFERENCES memory_item(id) ON DELETE CASCADE,
                row_rev INTEGER NOT NULL CHECK(row_rev>=1),
                prev_title TEXT NOT NULL,
                prev_body TEXT NOT NULL,
                prev_category TEXT NOT NULL CHECK(prev_category IN ('redline','preference','fact','note')),
                changed_at_ms INTEGER NOT NULL,
                PRIMARY KEY(item_id,row_rev)
            );
            INSERT INTO memory_subject(id,kind,name,created_at_ms,updated_at_ms) VALUES('sub-self','self','self',0,0);
            PRAGMA user_version = 1;",
        ),
        (
            "fake_v1_partial_index.sqlite",
            "CREATE TABLE memory_subject (
                id TEXT PRIMARY KEY NOT NULL,
                kind TEXT NOT NULL CHECK(kind IN ('self','matter','contact')),
                name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 120),
                contact_org TEXT CHECK(contact_org IS NULL OR (kind='contact' AND length(contact_org)<=120)),
                archived INTEGER NOT NULL DEFAULT 0 CHECK(archived IN (0,1)),
                row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL,
                CHECK((kind='self' AND id='sub-self' AND archived=0) OR (kind<>'self' AND id<>'sub-self'))
            );
            CREATE TABLE memory_item (
                id TEXT PRIMARY KEY NOT NULL,
                subject_id TEXT NOT NULL REFERENCES memory_subject(id) ON DELETE RESTRICT,
                matter_id TEXT REFERENCES memory_subject(id) ON DELETE RESTRICT,
                category TEXT NOT NULL CHECK(category IN ('redline','preference','fact','note')),
                title TEXT NOT NULL CHECK(length(trim(title)) BETWEEN 1 AND 160),
                body TEXT NOT NULL CHECK(length(trim(body)) BETWEEN 1 AND 4000),
                status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','muted')),
                row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE INDEX idx_memory_scope ON memory_item(matter_id,status,updated_at_ms DESC,id) WHERE 0;
            CREATE INDEX idx_memory_owner ON memory_item(subject_id,status,updated_at_ms DESC,id);
            CREATE TABLE memory_history (
                item_id TEXT NOT NULL REFERENCES memory_item(id) ON DELETE CASCADE,
                row_rev INTEGER NOT NULL CHECK(row_rev>=1),
                prev_title TEXT NOT NULL,
                prev_body TEXT NOT NULL,
                prev_category TEXT NOT NULL CHECK(prev_category IN ('redline','preference','fact','note')),
                changed_at_ms INTEGER NOT NULL,
                PRIMARY KEY(item_id,row_rev)
            );
            INSERT INTO memory_subject(id,kind,name,created_at_ms,updated_at_ms) VALUES('sub-self','self','self',0,0);
            PRAGMA user_version = 1;",
        ),
        (
            "fake_v1_altered_default.sqlite",
            "CREATE TABLE memory_subject (
                id TEXT PRIMARY KEY NOT NULL,
                kind TEXT NOT NULL CHECK(kind IN ('self','matter','contact')),
                name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 120),
                contact_org TEXT CHECK(contact_org IS NULL OR (kind='contact' AND length(contact_org)<=120)),
                archived INTEGER NOT NULL DEFAULT 0 CHECK(archived IN (0,1)),
                row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL,
                CHECK((kind='self' AND id='sub-self' AND archived=0) OR (kind<>'self' AND id<>'sub-self'))
            );
            CREATE TABLE memory_item (
                id TEXT PRIMARY KEY NOT NULL,
                subject_id TEXT NOT NULL REFERENCES memory_subject(id) ON DELETE RESTRICT,
                matter_id TEXT REFERENCES memory_subject(id) ON DELETE RESTRICT,
                category TEXT NOT NULL CHECK(category IN ('redline','preference','fact','note')),
                title TEXT NOT NULL CHECK(length(trim(title)) BETWEEN 1 AND 160),
                body TEXT NOT NULL CHECK(length(trim(body)) BETWEEN 1 AND 4000),
                status TEXT NOT NULL DEFAULT 'muted' CHECK(status IN ('active','muted')),
                row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE INDEX idx_memory_scope ON memory_item(matter_id,status,updated_at_ms DESC,id);
            CREATE INDEX idx_memory_owner ON memory_item(subject_id,status,updated_at_ms DESC,id);
            CREATE TABLE memory_history (
                item_id TEXT NOT NULL REFERENCES memory_item(id) ON DELETE CASCADE,
                row_rev INTEGER NOT NULL CHECK(row_rev>=1),
                prev_title TEXT NOT NULL,
                prev_body TEXT NOT NULL,
                prev_category TEXT NOT NULL CHECK(prev_category IN ('redline','preference','fact','note')),
                changed_at_ms INTEGER NOT NULL,
                PRIMARY KEY(item_id,row_rev)
            );
            INSERT INTO memory_subject(id,kind,name,created_at_ms,updated_at_ms) VALUES('sub-self','self','self',0,0);
            PRAGMA user_version = 1;",
        ),
    ];
    for (filename, sql) in fake_v1_cases {
        let path = dir.path(filename);
        {
            let raw = open_raw_sqlite(
                &path,
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_CREATE
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            );
            raw.execute_batch(sql).expect("seed fake v1");
        }
        let before = fs::read(&path).expect("read fake v1 bytes");
        assert_reject_preserves_bytes_and_sidecars(&path, &before, |err| {
            assert!(
                matches!(err, MemoryError::InvalidSchema { .. }),
                "expected InvalidSchema for {filename}, got {err:?}"
            );
        });
    }

    // 4b. WAL-mode fake v1 DB (closed cleanly) -> rejected via immutable probe, ZERO bytes modified, NO -wal/-shm!
    let fake_v1_wal = dir.path("fake_v1_wal_missing_index.sqlite");
    {
        let raw = open_raw_sqlite(
            &fake_v1_wal,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        raw.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE memory_subject (
                 id TEXT PRIMARY KEY NOT NULL,
                 kind TEXT NOT NULL CHECK(kind IN ('self','matter','contact')),
                 name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 120),
                 contact_org TEXT CHECK(contact_org IS NULL OR (kind='contact' AND length(contact_org)<=120)),
                 archived INTEGER NOT NULL DEFAULT 0 CHECK(archived IN (0,1)),
                 row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                 created_at_ms INTEGER NOT NULL,
                 updated_at_ms INTEGER NOT NULL,
                 CHECK((kind='self' AND id='sub-self' AND archived=0) OR (kind<>'self' AND id<>'sub-self'))
             );
             CREATE TABLE memory_item (
                 id TEXT PRIMARY KEY NOT NULL,
                 subject_id TEXT NOT NULL REFERENCES memory_subject(id) ON DELETE RESTRICT,
                 matter_id TEXT REFERENCES memory_subject(id) ON DELETE RESTRICT,
                 category TEXT NOT NULL CHECK(category IN ('redline','preference','fact','note')),
                 title TEXT NOT NULL CHECK(length(trim(title)) BETWEEN 1 AND 160),
                 body TEXT NOT NULL CHECK(length(trim(body)) BETWEEN 1 AND 4000),
                 status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','muted')),
                 row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
                 created_at_ms INTEGER NOT NULL,
                 updated_at_ms INTEGER NOT NULL
             );
             CREATE TABLE memory_history (
                 item_id TEXT NOT NULL REFERENCES memory_item(id) ON DELETE CASCADE,
                 row_rev INTEGER NOT NULL CHECK(row_rev>=1),
                 prev_title TEXT NOT NULL,
                 prev_body TEXT NOT NULL,
                 prev_category TEXT NOT NULL CHECK(prev_category IN ('redline','preference','fact','note')),
                 changed_at_ms INTEGER NOT NULL,
                 PRIMARY KEY(item_id,row_rev)
             );
             INSERT INTO memory_subject(id,kind,name,created_at_ms,updated_at_ms) VALUES('sub-self','self','self',0,0);
             PRAGMA user_version = 1;",
        )
        .expect("seed fake v1 wal");
    }
    let fake_v1_wal_bytes = fs::read(&fake_v1_wal).expect("read fake v1 wal");
    assert_reject_preserves_bytes_and_sidecars(
        &fake_v1_wal,
        &fake_v1_wal_bytes,
        |err| {
            assert!(
                matches!(err, MemoryError::InvalidSchema { .. }),
                "expected InvalidSchema for fake v1 wal, got {err:?}"
            );
        },
    );

    // 5. Random non-SQLite file & truncated file -> rejected, ZERO bytes modified, NO -wal/-shm!
    let random_file = dir.path("random.bin");
    let random_bytes =
        b"NOT_A_SQLITE_DB_RANDOM_PAYLOAD_\x00\xff\xfe\x12\x34".to_vec();
    fs::write(&random_file, &random_bytes).expect("write random file");
    assert_reject_preserves_bytes_and_sidecars(
        &random_file,
        &random_bytes,
        |err| {
            assert!(
                matches!(err, MemoryError::InvalidDatabaseFile { .. }),
                "unexpected error for random file: {err:?}"
            );
        },
    );

    // 6. Sibling runtime.sqlite is 100% untouched.
    assert_eq!(
        fs::read(&runtime_sentinel).expect("read runtime sentinel"),
        runtime_bytes
    );
}

#[test]
fn dm13_crash_recovery_with_deleted_and_zeroed_shm_preserves_wal_and_clears_canary()
 {
    let dir = ScratchDir::new("dm13-shm-crash");
    let db_path = dir.path(MEMORY_DB_FILENAME);
    let mut store = MemoryStore::open(&db_path).expect("open store");
    let matter = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "崩溃恢复事项".to_owned(),
            contact_org: None,
        })
        .expect("create matter");
    let scope = ManageScope::Matter {
        matter_id: matter.id.clone(),
    };

    // Subcase A: delete memory.sqlite-shm while memory.sqlite-wal is non-empty after forget.
    let item_a = store
        .create_item(CreateItemInput {
            subject_id: matter.id.clone(),
            matter_id: Some(matter.id.clone()),
            category: MemoryCategory::Fact,
            title: "缺失SHM金丝雀".to_owned(),
            body: "CANARY_DEL_SHM_1122".to_owned(),
        })
        .expect("create item A");
    let reader_a = open_raw_sqlite(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    );
    reader_a
        .execute_batch("BEGIN; SELECT COUNT(*) FROM memory_item;")
        .expect("hold snapshot A");
    let out_a = store
        .forget_item(ForgetItemInput {
            scope: scope.clone(),
            item_id: item_a.id.clone(),
            expected_rev: 1,
            include_archived: false,
        })
        .expect("forget item A");
    assert_eq!(out_a.cleanup.state, CleanupState::Pending);

    // Drop writer first, then read-only connection so -wal remains uncheckpointed on disk.
    drop(store);
    drop(reader_a);
    assert!(
        fs::metadata(wal_path(&db_path)).expect("wal exists").len() > 0,
        "expected non-empty -wal before deleting -shm"
    );
    let _ = fs::remove_file(shm_path(&db_path));
    assert!(!fs::exists(shm_path(&db_path)).expect("probe shm removed"));

    let mut recovered_a =
        MemoryStore::open(&db_path).expect("reopen recovers missing -shm");
    assert_eq!(
        recovered_a.cleanup_status().expect("status A").state,
        CleanupState::Completed
    );
    assert!(
        recovered_a
            .get_item(&scope, &item_a.id, true)
            .expect("item A stays deleted")
            .is_none()
    );
    assert_no_canary_bytes(&db_path, &["CANARY_DEL_SHM_1122"]);

    // Subcase B: overwrite memory.sqlite-shm with 0 bytes while memory.sqlite-wal is non-empty.
    let item_b = recovered_a
        .create_item(CreateItemInput {
            subject_id: matter.id.clone(),
            matter_id: Some(matter.id),
            category: MemoryCategory::Fact,
            title: "零字节SHM金丝雀".to_owned(),
            body: "CANARY_ZERO_SHM_3344".to_owned(),
        })
        .expect("create item B");
    let reader_b = open_raw_sqlite(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    );
    reader_b
        .execute_batch("BEGIN; SELECT COUNT(*) FROM memory_item;")
        .expect("hold snapshot B");
    let out_b = recovered_a
        .forget_item(ForgetItemInput {
            scope: scope.clone(),
            item_id: item_b.id.clone(),
            expected_rev: 1,
            include_archived: false,
        })
        .expect("forget item B");
    assert_eq!(out_b.cleanup.state, CleanupState::Pending);

    drop(recovered_a);
    drop(reader_b);
    assert!(
        fs::metadata(wal_path(&db_path))
            .expect("wal exists B")
            .len()
            > 0
    );
    fs::write(shm_path(&db_path), b"").expect("truncate -shm to 0 bytes");

    let recovered_b =
        MemoryStore::open(&db_path).expect("reopen recovers 0-byte -shm");
    assert_eq!(
        recovered_b.cleanup_status().expect("status B").state,
        CleanupState::Completed
    );
    assert!(
        recovered_b
            .get_item(&scope, &item_b.id, true)
            .expect("item B stays deleted")
            .is_none()
    );
    assert_no_canary_bytes(&db_path, &["CANARY_ZERO_SHM_3344"]);
    drop(recovered_b);

    // Subcase C: foreign live-WAL DB (user_version = 99 in -wal, no -shm) is rejected
    // with ZERO mutation to original DB, ZERO mutation to -wal, and ZERO -shm created!
    let foreign_wal_db = dir.path("foreign_live_wal.sqlite");
    {
        let writer = open_raw_sqlite(
            &foreign_wal_db,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        writer
            .execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE other_app(id INTEGER PRIMARY KEY);
                 PRAGMA user_version = 99;",
            )
            .expect("init foreign WAL");
        let hold_ro = open_raw_sqlite(
            &foreign_wal_db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        hold_ro
            .execute_batch("BEGIN; SELECT COUNT(*) FROM other_app;")
            .expect("hold foreign snapshot");
        writer
            .execute("INSERT INTO other_app(id) VALUES(1)", [])
            .expect("write WAL frame");
        drop(writer);
        drop(hold_ro);
    }
    let _ = fs::remove_file(shm_path(&foreign_wal_db));
    let foreign_db_before = fs::read(&foreign_wal_db).expect("read foreign db");
    let foreign_wal_before =
        fs::read(wal_path(&foreign_wal_db)).expect("read foreign wal");
    assert_ne!(foreign_wal_before.len(), 0);
    assert!(!fs::exists(shm_path(&foreign_wal_db)).expect("shm absent"));

    let err = MemoryStore::open(&foreign_wal_db)
        .expect_err("foreign live-WAL DB must be rejected");
    assert!(
        matches!(
            err,
            MemoryError::UnsupportedSchemaVersion {
                found: 99,
                expected: MEMORY_SCHEMA_VERSION
            }
        ),
        "unexpected error: {err:?}"
    );
    assert_eq!(
        fs::read(&foreign_wal_db).expect("foreign db unchanged"),
        foreign_db_before
    );
    assert_eq!(
        fs::read(wal_path(&foreign_wal_db)).expect("foreign wal unchanged"),
        foreign_wal_before
    );
    assert!(
        !fs::exists(shm_path(&foreign_wal_db)).expect("probe shm after reject"),
        "rejected foreign live-WAL DB must NOT create -shm in original directory"
    );
}

#[test]
fn dm14_special_char_unc_and_windows_long_path_wal_probe() {
    let dir = ScratchDir::new("dm14-paths");

    // 1. UNC and device prefixes fail closed immediately.
    assert!(matches!(
        MemoryStore::open(Path::new(r"\\server\share\memory.sqlite")),
        Err(MemoryError::InvalidDatabaseFile { .. })
    ));
    assert!(matches!(
        MemoryStore::open(Path::new(r"\\.\CON")),
        Err(MemoryError::InvalidDatabaseFile { .. })
    ));

    // 2. CJK + spaces + `#` + `%` directory: create -> close (closed WAL) -> reopen -> verify intact,
    // plus reject foreign closed WAL in the same special-char dir with zero side effects.
    let special_dir = dir.path("青禾 #1 50% space dir");
    fs::create_dir_all(&special_dir).expect("create special dir");
    let special_db = special_dir.join(MEMORY_DB_FILENAME);
    let item_id = {
        let mut store =
            MemoryStore::open(&special_db).expect("open special-char db");
        let item = store
            .create_item(CreateItemInput {
                subject_id: SELF_SUBJECT_ID.to_owned(),
                matter_id: None,
                category: MemoryCategory::Note,
                title: "特殊路径验证".to_owned(),
                body: "重开可见".to_owned(),
            })
            .expect("create item in special dir");
        item.id
    };
    let reopened =
        MemoryStore::open(&special_db).expect("reopen closed-WAL special dir");
    let found = reopened
        .get_item(&ManageScope::SelfGlobal, &item_id, false)
        .expect("get item")
        .expect("item persisted across closed-WAL reopen");
    assert_eq!(found.body, "重开可见");
    drop(reopened);

    let foreign_special = special_dir.join("foreign #2 99%.sqlite");
    {
        let raw = open_raw_sqlite(
            &foreign_special,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        raw.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE memory_subject(id TEXT PRIMARY KEY);
             PRAGMA user_version = 1;",
        )
        .expect("seed foreign special wal");
    }
    let before = fs::read(&foreign_special).expect("read foreign special");
    assert_reject_preserves_bytes_and_sidecars(
        &foreign_special,
        &before,
        |err| {
            assert!(matches!(err, MemoryError::InvalidSchema { .. }));
        },
    );

    // 3. Windows >265-char long path: create -> close (closed WAL) -> reopen + foreign WAL reject!
    #[cfg(windows)]
    {
        let mut deep_dir = dir.0.clone();
        for idx in 0..6 {
            deep_dir.push(format!(
                "seg_{idx}_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            ));
        }
        let long_db = deep_dir.join(MEMORY_DB_FILENAME);
        assert!(
            long_db.to_string_lossy().len() > 265,
            "expected > 265 chars, got {}",
            long_db.to_string_lossy().len()
        );
        let long_item_id = {
            let mut store =
                MemoryStore::open(&long_db).expect("create >265-char db");
            store
                .create_item(CreateItemInput {
                    subject_id: SELF_SUBJECT_ID.to_owned(),
                    matter_id: None,
                    category: MemoryCategory::Fact,
                    title: "长路径记忆".to_owned(),
                    body: "Windows >265 chars".to_owned(),
                })
                .expect("create item in long path")
                .id
        };
        let reopened_long = MemoryStore::open(&long_db)
            .expect("reopen >265-char closed-WAL db");
        assert_eq!(
            reopened_long
                .get_item(&ManageScope::SelfGlobal, &long_item_id, false)
                .expect("get long item")
                .expect("present")
                .body,
            "Windows >265 chars"
        );
        drop(reopened_long);

        let long_foreign = deep_dir.join("foreign_long_wal.sqlite");
        {
            let raw = open_raw_sqlite(
                &long_foreign,
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_CREATE
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            );
            raw.execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE memory_subject(id TEXT PRIMARY KEY);
                 PRAGMA user_version = 1;",
            )
            .expect("seed long foreign wal");
        }
        let long_before = fs::read(&long_foreign).expect("read long foreign");
        assert_reject_preserves_bytes_and_sidecars(
            &long_foreign,
            &long_before,
            |err| {
                assert!(matches!(err, MemoryError::InvalidSchema { .. }));
            },
        );
    }

    // 4. Read-only foreign live-WAL DB (missing -shm): rejects without mutating original
    // bytes or creating -shm, and scratch copy remains removable despite read-only source.
    let ro_wal_db = dir.path("readonly_foreign_live_wal.sqlite");
    {
        let writer = open_raw_sqlite(
            &ro_wal_db,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        writer
            .execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE other_ro(id INTEGER PRIMARY KEY);
                 PRAGMA user_version = 99;",
            )
            .expect("init readonly foreign WAL");
        let hold_ro = open_raw_sqlite(
            &ro_wal_db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        hold_ro
            .execute_batch("BEGIN; SELECT COUNT(*) FROM other_ro;")
            .expect("hold snapshot");
        writer
            .execute("INSERT INTO other_ro(id) VALUES(1)", [])
            .expect("write wal frame");
        drop(writer);
        drop(hold_ro);
    }
    let ro_wal_file = wal_path(&ro_wal_db);
    let _ = fs::remove_file(shm_path(&ro_wal_db));
    let ro_db_before = fs::read(&ro_wal_db).expect("read ro db");
    let ro_wal_before = fs::read(&ro_wal_file).expect("read ro wal");
    for file in [&ro_wal_db, &ro_wal_file] {
        let mut perms = fs::metadata(file).expect("meta").permissions();
        perms.set_readonly(true);
        fs::set_permissions(file, perms).expect("set readonly");
    }

    let ro_err = MemoryStore::open(&ro_wal_db)
        .expect_err("read-only foreign live-WAL DB must be rejected");
    assert!(matches!(
        ro_err,
        MemoryError::UnsupportedSchemaVersion {
            found: 99,
            expected: MEMORY_SCHEMA_VERSION
        }
    ));
    assert_eq!(fs::read(&ro_wal_db).expect("ro db unchanged"), ro_db_before);
    assert_eq!(
        fs::read(&ro_wal_file).expect("ro wal unchanged"),
        ro_wal_before
    );
    assert!(!fs::exists(shm_path(&ro_wal_db)).expect("no shm created"));

    for file in [&ro_wal_db, &ro_wal_file] {
        let mut perms = fs::metadata(file).expect("meta").permissions();
        #[expect(
            clippy::permissions_set_readonly_false,
            reason = "test fixture cleanup on Windows requires clearing read-only flag"
        )]
        perms.set_readonly(false);
        fs::set_permissions(file, perms).expect("clear readonly");
    }
}

// ---------------------------------------------------------------------------
// DM-13 real subprocess hard-kill recovery across all 3 stages:
//   (a) pre-commit kill -> original item + history intact
//   (b) post-commit, pre-checkpoint kill -> no resurrection + cleanup completes
//   (c) post-cleanup kill -> zero managed canary bytes in memory.sqlite & -wal
// ---------------------------------------------------------------------------

const ENV_DM13_ROOT: &str = "FLOWY_DM13_TEST_ROOT";
const ENV_DM13_MATTER_ID: &str = "FLOWY_DM13_MATTER_ID";
const ENV_DM13_ITEM_ID: &str = "FLOWY_DM13_ITEM_ID";

struct ChildReapGuard(Option<Child>);

impl Drop for ChildReapGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn wait_for_barrier(path: &Path, label: &str) {
    let deadline =
        Instant::now() + flowy_core::test_wait_timeout(Duration::from_secs(15));
    while !fs::exists(path).expect("poll barrier file") {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for DM-13 barrier '{label}' at {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn spawn_dm13_child(
    test_name: &str,
    root: &Path,
    matter_id: &str,
    item_id: &str,
) -> ChildReapGuard {
    let child = Command::new(std::env::current_exe().expect("current_exe"))
        .args(["--exact", test_name, "--ignored", "--nocapture"])
        .env(ENV_DM13_ROOT, root)
        .env(ENV_DM13_MATTER_ID, matter_id)
        .env(ENV_DM13_ITEM_ID, item_id)
        .spawn()
        .expect("spawn DM-13 child test binary");
    assert_ne!(child.id(), std::process::id());
    ChildReapGuard(Some(child))
}

fn kill_and_reap_child(guard: &mut ChildReapGuard) {
    let mut proc = guard.0.take().expect("active DM-13 child process");
    assert_ne!(proc.id(), std::process::id());
    proc.kill().expect("hard-kill own DM-13 child process");
    let status = proc.wait().expect("reap hard-killed DM-13 child process");
    assert!(
        !status.success(),
        "hard-killed child must terminate abnormally, got {status:?}"
    );
}

fn assert_sqlite_healthy(db_path: &Path) {
    let raw = open_raw_sqlite(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    );
    let integrity: String = raw
        .query_row("PRAGMA integrity_check;", [], |r| r.get(0))
        .expect("integrity_check");
    assert_eq!(integrity, "ok", "SQLite integrity_check failed");
    let fk_errors: i64 = raw
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check;", [], |r| {
            r.get(0)
        })
        .expect("foreign_key_check");
    assert_eq!(fk_errors, 0, "SQLite foreign_key_check found violations");
}

fn seed_dm13_canary_item(db_path: &Path, stage_tag: &str) -> (String, String) {
    let mut store = MemoryStore::open(db_path).expect("open store for seed");
    let matter = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: format!("硬杀恢复事项-{stage_tag}"),
            contact_org: None,
        })
        .expect("create matter");
    let scope = ManageScope::Matter {
        matter_id: matter.id.clone(),
    };
    let item = store
        .create_item(CreateItemInput {
            subject_id: matter.id.clone(),
            matter_id: Some(matter.id.clone()),
            category: MemoryCategory::Fact,
            title: "绝密硬杀金丝雀".to_owned(),
            body: format!("HIST_ALPHA_7731_{stage_tag}"),
        })
        .expect("create v1");
    let item = store
        .update_item(UpdateItemInput {
            scope: scope.clone(),
            item_id: item.id,
            expected_rev: 1,
            category: MemoryCategory::Fact,
            title: "绝密硬杀金丝雀".to_owned(),
            body: format!("HIST_BETA_8842_{stage_tag}"),
        })
        .expect("edit v2");
    let item = store
        .update_item(UpdateItemInput {
            scope,
            item_id: item.id,
            expected_rev: 2,
            category: MemoryCategory::Fact,
            title: "绝密硬杀金丝雀".to_owned(),
            body: format!("CANARY_FORGET_9917 翃飍靐 {stage_tag}"),
        })
        .expect("edit v3");
    assert_eq!(item.row_rev, 3);
    drop(store);
    (matter.id, item.id)
}

#[test]
#[ignore = "child entrypoint for DM-13 stage (a1) pre-commit MemoryStore::forget_item hard-kill"]
fn dm13_child_pre_commit_memory_store_forget_blocked() {
    let root = PathBuf::from(std::env::var_os(ENV_DM13_ROOT).expect("root"));
    let matter_id = std::env::var(ENV_DM13_MATTER_ID).expect("matter_id");
    let item_id = std::env::var(ENV_DM13_ITEM_ID).expect("item_id");
    let db_path = root.join(MEMORY_DB_FILENAME);

    let mut store = MemoryStore::open(&db_path).expect("child open store");
    atomic_write_durable(&root.join("a1.store_opened"), b"1")
        .expect("signal store_opened");
    wait_for_barrier(&root.join("a1.parent_locked"), "a1.parent_locked");

    atomic_write_durable(&root.join("a1.entering_forget"), b"1")
        .expect("signal entering_forget");
    let res = store.forget_item(ForgetItemInput {
        scope: ManageScope::Matter { matter_id },
        item_id,
        expected_rev: 3,
        include_archived: false,
    });
    // Parent holds BEGIN IMMEDIATE across child.kill(); even under extreme CI scheduling delay
    // where busy_timeout elapses first, forget MUST NOT commit and child parks for hard-kill.
    assert!(
        res.is_err(),
        "forget_item must not commit while parent holds BEGIN IMMEDIATE: {res:?}"
    );
    wait_for_barrier(&root.join("never.created"), "killed-by-parent");
}

#[test]
#[ignore = "child entrypoint for DM-13 stage (a2) pre-commit uncommitted DELETE+CASCADE hard-kill"]
fn dm13_child_pre_commit_uncommitted_delete_cascade() {
    let root = PathBuf::from(std::env::var_os(ENV_DM13_ROOT).expect("root"));
    let item_id = std::env::var(ENV_DM13_ITEM_ID).expect("item_id");
    let db_path = root.join(MEMORY_DB_FILENAME);

    let raw = open_raw_sqlite(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    );
    raw.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA secure_delete = ON;
         PRAGMA synchronous = FULL;
         PRAGMA cache_size = 1;
         BEGIN IMMEDIATE;",
    )
    .expect("begin uncommitted delete tx");
    let deleted = raw
        .execute(
            "DELETE FROM memory_item WHERE id = ?1 AND row_rev = 3",
            params![item_id],
        )
        .expect("execute uncommitted delete");
    assert_eq!(deleted, 1);
    let in_tx_items: i64 = raw
        .query_row("SELECT COUNT(*) FROM memory_item", [], |r| r.get(0))
        .expect("count items in tx");
    let in_tx_hist: i64 = raw
        .query_row("SELECT COUNT(*) FROM memory_history", [], |r| r.get(0))
        .expect("count history in tx");
    assert_eq!(in_tx_items, 0);
    assert_eq!(in_tx_hist, 0);

    atomic_write_durable(&root.join("a2.uncommitted_deleted"), b"1")
        .expect("signal uncommitted_deleted");
    // Stay parked inside uncommitted BEGIN IMMEDIATE until parent hard-kills this PID.
    wait_for_barrier(&root.join("never.created"), "killed-before-commit");
}

#[test]
fn dm13_real_child_hard_kill_stage_a_pre_commit() {
    // Sub-window (a1): real MemoryStore::forget_item blocked on BEGIN IMMEDIATE pre-commit.
    {
        let dir = ScratchDir::new("dm13-kill-a1");
        let db_path = dir.path(MEMORY_DB_FILENAME);
        let (matter_id, item_id) = seed_dm13_canary_item(&db_path, "STAGE_A1");
        let scope = ManageScope::Matter {
            matter_id: matter_id.clone(),
        };

        let mut child = spawn_dm13_child(
            "store_tests::dm13_child_pre_commit_memory_store_forget_blocked",
            &dir.0,
            &matter_id,
            &item_id,
        );
        wait_for_barrier(&dir.path("a1.store_opened"), "a1.store_opened");

        let locker = open_raw_sqlite(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        locker
            .execute_batch("BEGIN IMMEDIATE;")
            .expect("parent acquire write lock");
        atomic_write_durable(&dir.path("a1.parent_locked"), b"1")
            .expect("signal parent_locked");
        wait_for_barrier(&dir.path("a1.entering_forget"), "a1.entering_forget");
        std::thread::sleep(Duration::from_millis(50));

        kill_and_reap_child(&mut child);
        locker.execute_batch("ROLLBACK;").expect("rollback locker");
        drop(locker);

        let reopened =
            MemoryStore::open(&db_path).expect("reopen after stage a1 kill");
        let item = reopened
            .get_item(&scope, &item_id, false)
            .expect("get intact item")
            .expect("pre-commit kill must keep original item intact");
        assert_eq!(item.row_rev, 3);
        assert_eq!(item.status, MemoryStatus::Active);
        assert_eq!(item.body, "CANARY_FORGET_9917 翃飍靐 STAGE_A1");
        let hist = reopened
            .list_item_history(&scope, &item_id, false)
            .expect("get intact history");
        assert_eq!(hist.len(), 2);
        assert_eq!(hist[0].prev_body, "HIST_BETA_8842_STAGE_A1");
        assert_eq!(hist[1].prev_body, "HIST_ALPHA_7731_STAGE_A1");
        drop(reopened);
        assert_sqlite_healthy(&db_path);
    }

    // Sub-window (a2): uncommitted DELETE + CASCADE in WAL tx hard-killed before COMMIT.
    {
        let dir = ScratchDir::new("dm13-kill-a2");
        let db_path = dir.path(MEMORY_DB_FILENAME);
        let (matter_id, item_id) = seed_dm13_canary_item(&db_path, "STAGE_A2");
        let scope = ManageScope::Matter {
            matter_id: matter_id.clone(),
        };

        let mut child = spawn_dm13_child(
            "store_tests::dm13_child_pre_commit_uncommitted_delete_cascade",
            &dir.0,
            &matter_id,
            &item_id,
        );
        wait_for_barrier(
            &dir.path("a2.uncommitted_deleted"),
            "a2.uncommitted_deleted",
        );
        kill_and_reap_child(&mut child);

        let reopened =
            MemoryStore::open(&db_path).expect("reopen after stage a2 kill");
        let item = reopened
            .get_item(&scope, &item_id, false)
            .expect("get intact item a2")
            .expect("uncommitted delete kill must roll back cleanly");
        assert_eq!(item.row_rev, 3);
        assert_eq!(item.status, MemoryStatus::Active);
        assert_eq!(item.body, "CANARY_FORGET_9917 翃飍靐 STAGE_A2");
        let hist = reopened
            .list_item_history(&scope, &item_id, false)
            .expect("get intact history a2");
        assert_eq!(hist.len(), 2);
        assert_eq!(hist[0].prev_body, "HIST_BETA_8842_STAGE_A2");
        assert_eq!(hist[1].prev_body, "HIST_ALPHA_7731_STAGE_A2");
        drop(reopened);
        assert_sqlite_healthy(&db_path);
    }
}

#[test]
#[ignore = "child entrypoint for DM-13 stage (b) post-commit pre-checkpoint hard-kill"]
fn dm13_child_post_commit_pre_checkpoint() {
    let root = PathBuf::from(std::env::var_os(ENV_DM13_ROOT).expect("root"));
    let matter_id = std::env::var(ENV_DM13_MATTER_ID).expect("matter_id");
    let item_id = std::env::var(ENV_DM13_ITEM_ID).expect("item_id");
    let db_path = root.join(MEMORY_DB_FILENAME);

    let mut store = MemoryStore::open(&db_path).expect("child open store");
    let scope = ManageScope::Matter { matter_id };
    let outcome = store
        .forget_item(ForgetItemInput {
            scope: scope.clone(),
            item_id: item_id.clone(),
            expected_rev: 3,
            include_archived: false,
        })
        .expect("forget commits while parent reader holds snapshot");
    assert_eq!(
        outcome.cleanup.state,
        CleanupState::Pending,
        "checkpoint must be blocked by parent snapshot: {:?}",
        outcome.cleanup
    );
    assert!(
        store
            .get_item(&scope, &item_id, true)
            .expect("get after forget")
            .is_none()
    );

    atomic_write_durable(&root.join("b.committed_pending"), b"1")
        .expect("signal committed_pending");
    // Stay parked with uncheckpointed WAL frames until parent hard-kills this PID.
    wait_for_barrier(
        &root.join("never.created"),
        "killed-post-commit-pre-checkpoint",
    );
}

#[test]
fn dm13_real_child_hard_kill_stage_b_post_commit_pre_checkpoint() {
    let dir = ScratchDir::new("dm13-kill-b");
    let db_path = dir.path(MEMORY_DB_FILENAME);
    let (matter_id, item_id) = seed_dm13_canary_item(&db_path, "STAGE_B");
    let scope = ManageScope::Matter {
        matter_id: matter_id.clone(),
    };

    // 2nd read-only connection holds an active WAL snapshot so child's forget commits
    // into -wal while PRAGMA wal_checkpoint(TRUNCATE) stays blocked (Pending).
    let reader = open_raw_sqlite(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    );
    reader
        .execute_batch("BEGIN; SELECT COUNT(*) FROM memory_item;")
        .expect("hold WAL read snapshot");

    let mut child = spawn_dm13_child(
        "store_tests::dm13_child_post_commit_pre_checkpoint",
        &dir.0,
        &matter_id,
        &item_id,
    );
    wait_for_barrier(&dir.path("b.committed_pending"), "b.committed_pending");
    kill_and_reap_child(&mut child);

    assert!(
        fs::metadata(wal_path(&db_path))
            .expect("wal exists after kill")
            .len()
            > 0,
        "expected uncheckpointed non-empty -wal after post-commit pre-checkpoint hard-kill"
    );

    // Even while reader still holds snapshot, reopen does NOT resurrect item and honestly reports Pending.
    {
        let while_busy = MemoryStore::open(&db_path)
            .expect("reopen while reader still holds snapshot");
        assert!(
            while_busy
                .get_item(&scope, &item_id, true)
                .expect("item must not resurrect")
                .is_none()
        );
        assert!(matches!(
            while_busy.list_item_history(&scope, &item_id, true),
            Err(MemoryError::NotFound)
        ));
        assert_eq!(
            while_busy.cleanup_status().expect("status").state,
            CleanupState::Pending
        );
    }

    // Release 2nd reader; read-only close leaves -wal uncheckpointed until MemoryStore::open recovers it.
    drop(reader);
    assert!(
        fs::metadata(wal_path(&db_path))
            .expect("wal remains non-empty after ro drop")
            .len()
            > 0,
        "expected non-empty -wal right before recovery reopen"
    );

    let reopened =
        MemoryStore::open(&db_path).expect("reopen completes pending cleanup");
    let cleanup = reopened.cleanup_status().expect("cleanup status");
    assert_eq!(cleanup.state, CleanupState::Completed, "{cleanup:?}");
    assert_eq!(cleanup.busy, 0);
    assert_eq!(cleanup.log_frames, 0);
    assert_eq!(cleanup.checkpointed_frames, 0);
    assert_eq!(cleanup.wal_bytes, 0);
    assert!(
        reopened
            .get_item(&scope, &item_id, true)
            .expect("item stays deleted")
            .is_none()
    );
    assert!(matches!(
        reopened.list_item_history(&scope, &item_id, true),
        Err(MemoryError::NotFound)
    ));
    drop(reopened);

    {
        let raw = open_raw_sqlite(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        let items: i64 = raw
            .query_row("SELECT COUNT(*) FROM memory_item", [], |r| r.get(0))
            .expect("item count");
        let hist: i64 = raw
            .query_row("SELECT COUNT(*) FROM memory_history", [], |r| r.get(0))
            .expect("history count");
        assert_eq!(items, 0);
        assert_eq!(hist, 0);
    }
    assert_no_canary_bytes(
        &db_path,
        &[
            "CANARY_FORGET_9917",
            "翃飍靐",
            "HIST_ALPHA_7731_STAGE_B",
            "HIST_BETA_8842_STAGE_B",
        ],
    );
    assert_sqlite_healthy(&db_path);
}

#[test]
#[ignore = "child entrypoint for DM-13 stage (c) post-cleanup hard-kill"]
fn dm13_child_post_cleanup_hard_kill() {
    let root = PathBuf::from(std::env::var_os(ENV_DM13_ROOT).expect("root"));
    let matter_id = std::env::var(ENV_DM13_MATTER_ID).expect("matter_id");
    let item_id = std::env::var(ENV_DM13_ITEM_ID).expect("item_id");
    let db_path = root.join(MEMORY_DB_FILENAME);

    let mut store = MemoryStore::open(&db_path).expect("child open store");
    let outcome = store
        .forget_item(ForgetItemInput {
            scope: ManageScope::Matter { matter_id },
            item_id,
            expected_rev: 3,
            include_archived: false,
        })
        .expect("forget + truncate cleanup");
    assert_eq!(
        outcome.cleanup.state,
        CleanupState::Completed,
        "{:?}",
        outcome.cleanup
    );
    assert_eq!(outcome.cleanup.wal_bytes, 0);

    atomic_write_durable(&root.join("c.cleaned"), b"1")
        .expect("signal cleaned");
    // Stay parked with open connection (never closing cleanly) until parent hard-kills this PID.
    wait_for_barrier(&root.join("never.created"), "killed-post-cleanup");
}

#[test]
fn dm13_real_child_hard_kill_stage_c_post_cleanup() {
    let dir = ScratchDir::new("dm13-kill-c");
    let db_path = dir.path(MEMORY_DB_FILENAME);
    let (matter_id, item_id) = seed_dm13_canary_item(&db_path, "STAGE_C");
    let scope = ManageScope::Matter {
        matter_id: matter_id.clone(),
    };

    let mut child = spawn_dm13_child(
        "store_tests::dm13_child_post_cleanup_hard_kill",
        &dir.0,
        &matter_id,
        &item_id,
    );
    wait_for_barrier(&dir.path("c.cleaned"), "c.cleaned");
    kill_and_reap_child(&mut child);

    let needles = [
        "CANARY_FORGET_9917",
        "翃飍靐",
        "HIST_ALPHA_7731_STAGE_C",
        "HIST_BETA_8842_STAGE_C",
    ];
    // Zero managed canary bytes in BOTH memory.sqlite and -wal immediately after hard-kill...
    assert_no_canary_bytes(&db_path, &needles);

    // ...and after reopening in a fresh MemoryStore handle.
    let reopened =
        MemoryStore::open(&db_path).expect("reopen after post-cleanup kill");
    let cleanup = reopened.cleanup_status().expect("cleanup status");
    assert_eq!(cleanup.state, CleanupState::Completed, "{cleanup:?}");
    assert_eq!(cleanup.wal_bytes, 0);
    assert!(
        reopened
            .get_item(&scope, &item_id, true)
            .expect("item remains deleted")
            .is_none()
    );
    assert!(matches!(
        reopened.list_item_history(&scope, &item_id, true),
        Err(MemoryError::NotFound)
    ));
    drop(reopened);

    {
        let raw = open_raw_sqlite(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        let items: i64 = raw
            .query_row("SELECT COUNT(*) FROM memory_item", [], |r| r.get(0))
            .expect("item count");
        let hist: i64 = raw
            .query_row("SELECT COUNT(*) FROM memory_history", [], |r| r.get(0))
            .expect("history count");
        assert_eq!(items, 0);
        assert_eq!(hist, 0);
    }
    assert_no_canary_bytes(&db_path, &needles);
    assert_sqlite_healthy(&db_path);
}

#[test]
fn dm22_v1_to_v2_upgrade_wal_fault_rollback_and_fake_v2_rejections() {
    use crate::schema::{
        INIT_V1_DDL, initialize_or_upgrade_schema_with_fault, verify_v1_schema,
    };

    let dir = ScratchDir::new("dm22-v1-v2");

    // 1. Seed a valid v1 database with subject, item, and history.
    let v1_db = dir.path("v1.sqlite");
    {
        let raw = open_raw_sqlite(
            &v1_db,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        raw.execute_batch(INIT_V1_DDL).expect("init v1");
        raw.execute_batch(
            "INSERT INTO memory_subject(id,kind,name,archived,row_rev,created_at_ms,updated_at_ms)
                 VALUES('sub-m1','matter','青禾一期',0,1,100,100);
             INSERT INTO memory_item(id,subject_id,matter_id,category,title,body,status,row_rev,created_at_ms,updated_at_ms)
                 VALUES('mem-1','sub-m1','sub-m1','fact','含税报价','33万','active',2,100,200);
             INSERT INTO memory_history(item_id,row_rev,prev_title,prev_body,prev_category,changed_at_ms)
                 VALUES('mem-1',1,'含税报价','32万','fact',200);",
        )
        .expect("seed v1 rows");
    }

    // 1a. Mid-DDL fault rolls back completely, leaving user_version=1 and valid v1 schema untouched.
    {
        let mut raw = open_raw_sqlite(
            &v1_db,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        let err = initialize_or_upgrade_schema_with_fault(&mut raw, |_| {
            Err(MemoryError::Validation {
                reason: "injected mid-ddl failure".to_owned(),
            })
        })
        .expect_err("injected fault must fail upgrade");
        assert!(matches!(err, MemoryError::Validation { .. }));
        let ver: u32 = raw
            .query_row("PRAGMA user_version;", [], |r| r.get(0))
            .expect("user_version after rollback");
        assert_eq!(ver, 1);
        verify_v1_schema(&raw).expect("v1 schema intact after rollback");
        let body: String = raw
            .query_row(
                "SELECT body FROM memory_item WHERE id = 'mem-1'",
                [],
                |r| r.get(0),
            )
            .expect("row intact");
        assert_eq!(body, "33万");
    }

    // 1b. Normal open upgrades v1 -> v2, preserves all rows/revs/history, and repeats cleanly.
    let store = MemoryStore::open(&v1_db).expect("upgrade v1 to v2");
    let scope = ManageScope::Matter {
        matter_id: "sub-m1".to_owned(),
    };
    let detail = store
        .get_item_detail(&scope, "mem-1", false)
        .expect("get detail")
        .expect("item exists");
    assert_eq!(detail.item.row_rev, 2);
    assert_eq!(detail.item.body, "33万");
    assert_eq!(detail.source_excerpt, None);
    let hist = store
        .list_item_history(&scope, "mem-1", false)
        .expect("history");
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].prev_body, "32万");
    drop(store);

    {
        let raw = open_raw_sqlite(
            &v1_db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        let ver: u32 = raw
            .query_row("PRAGMA user_version;", [], |r| r.get(0))
            .expect("user_version v2");
        assert_eq!(ver, MEMORY_SCHEMA_VERSION);
    }
    let reopened = MemoryStore::open(&v1_db).expect("repeat open v2");
    assert_eq!(
        reopened
            .get_item(&scope, "mem-1", false)
            .expect("get")
            .expect("exists")
            .body,
        "33万"
    );
    drop(reopened);

    // 2. Valid v1 database with live uncheckpointed WAL upgrades cleanly without data loss.
    let v1_wal_db = dir.path("v1_wal.sqlite");
    {
        let writer = open_raw_sqlite(
            &v1_wal_db,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        writer
            .execute_batch("PRAGMA journal_mode = WAL;")
            .expect("wal mode");
        writer.execute_batch(INIT_V1_DDL).expect("init v1 wal");
        let hold_ro = open_raw_sqlite(
            &v1_wal_db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        hold_ro
            .execute_batch("BEGIN DEFERRED; SELECT COUNT(*) FROM memory_item;")
            .expect("pin wal");
        writer
            .execute_batch(
                "INSERT INTO memory_item(id,subject_id,matter_id,category,title,body,status,row_rev,created_at_ms,updated_at_ms)
                 VALUES('mem-wal','sub-self',NULL,'note','WAL条目','来自未刷盘WAL','active',1,10,10);",
            )
            .expect("insert into wal");
        drop(writer);
        drop(hold_ro);
    }
    let _ = fs::remove_file(shm_path(&v1_wal_db));
    assert!(fs::metadata(wal_path(&v1_wal_db)).expect("wal meta").len() > 0);
    let upgraded_wal = MemoryStore::open(&v1_wal_db).expect("upgrade v1 WAL");
    assert_eq!(
        upgraded_wal
            .get_item(&ManageScope::SelfGlobal, "mem-wal", false)
            .expect("get wal item")
            .expect("wal item preserved")
            .body,
        "来自未刷盘WAL"
    );
    drop(upgraded_wal);

    // 3. Fake user_version = 2 variants and v1-with-extra-excerpt-table are rejected with 0 bytes mutated.
    let fake_cases: [(&str, String); 4] = [
        (
            "fake_v2_missing_excerpt.sqlite",
            format!("{INIT_V1_DDL}\nPRAGMA user_version = 2;"),
        ),
        (
            "fake_v2_wrong_fk.sqlite",
            format!(
                "{INIT_V1_DDL}\nCREATE TABLE memory_source_excerpt (item_id TEXT PRIMARY KEY NOT NULL REFERENCES memory_item(id) ON DELETE RESTRICT, excerpt TEXT NOT NULL CHECK(length(trim(excerpt)) BETWEEN 1 AND 4000));\nPRAGMA user_version = 2;"
            ),
        ),
        (
            "fake_v2_missing_check.sqlite",
            format!(
                "{INIT_V1_DDL}\nCREATE TABLE memory_source_excerpt (item_id TEXT PRIMARY KEY NOT NULL REFERENCES memory_item(id) ON DELETE CASCADE, excerpt TEXT NOT NULL);\nPRAGMA user_version = 2;"
            ),
        ),
        (
            "fake_v1_with_excerpt_table.sqlite",
            format!(
                "{INIT_V1_DDL}\nCREATE TABLE memory_source_excerpt (item_id TEXT PRIMARY KEY NOT NULL REFERENCES memory_item(id) ON DELETE CASCADE, excerpt TEXT NOT NULL CHECK(length(trim(excerpt)) BETWEEN 1 AND 4000));"
            ),
        ),
    ];
    for (name, sql) in fake_cases {
        let p = dir.path(name);
        {
            let raw = open_raw_sqlite(
                &p,
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_CREATE
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            );
            raw.execute_batch(&sql).expect("seed fake db");
        }
        let before = fs::read(&p).expect("read fake bytes");
        assert_reject_preserves_bytes_and_sidecars(&p, &before, |err| {
            assert!(
                matches!(err, MemoryError::InvalidSchema { .. }),
                "expected InvalidSchema for {name}, got {err:?}"
            );
        });
    }
}

#[test]
fn dm22_excerpt_atomicity_validation_isolation_edit_and_forget_scrub() {
    let dir = ScratchDir::new("dm22-excerpt");
    let db_path = dir.path(MEMORY_DB_FILENAME);
    let mut store = MemoryStore::open(&db_path).expect("open v2 store");

    let matter_a = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾一期".to_owned(),
            contact_org: None,
        })
        .expect("matter A");
    let matter_b = store
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾一期".to_owned(),
            contact_org: None,
        })
        .expect("matter B");

    let base_input = CreateItemInput {
        subject_id: matter_a.id.clone(),
        matter_id: Some(matter_a.id.clone()),
        category: MemoryCategory::Redline,
        title: "试算红线".to_owned(),
        body: "试算不得作为报价".to_owned(),
    };

    // Invalid excerpts are rejected before writing either table.
    let over_limit = "中".repeat(4_001);
    for bad in ["", "   \n\t ", "含空字节\0拒绝", over_limit.as_str()] {
        let err = store
            .create_item_with_excerpt(base_input.clone(), Some(bad.to_owned()))
            .expect_err("invalid excerpt must fail");
        assert!(matches!(err, MemoryError::Validation { .. }), "{err:?}");
    }

    // Injected failure after memory_item insert rolls back BOTH memory_item and memory_source_excerpt.
    let raw_excerpt =
        "总价 32万  只供试算，\n不要报价 🚫 EXCERPT_CANARY_DM22_翃";
    let err = store
        .create_item_with_excerpt_fault(
            base_input.clone(),
            Some(raw_excerpt.to_owned()),
            |_| {
                Err(MemoryError::Validation {
                    reason: "injected excerpt insert failure".to_owned(),
                })
            },
        )
        .expect_err("injected fault must fail");
    assert!(matches!(err, MemoryError::Validation { .. }));

    // Exactly 4000 Unicode scalars succeeds, and raw excerpt with double spaces/newline/emoji preserves exact bytes.
    let max_excerpt = "中".repeat(4_000);
    let max_item = store
        .create_item_with_excerpt(base_input.clone(), Some(max_excerpt.clone()))
        .expect("4000 scalars allowed");
    let scope_a = ManageScope::Matter {
        matter_id: matter_a.id.clone(),
    };
    let scope_b = ManageScope::Matter {
        matter_id: matter_b.id,
    };
    assert_eq!(
        store
            .get_item_detail(&scope_a, &max_item.id, false)
            .expect("detail max")
            .expect("exists")
            .source_excerpt
            .as_deref(),
        Some(max_excerpt.as_str())
    );

    // Without excerpt (None), zero rows added to memory_source_excerpt.
    let no_excerpt_item = store
        .create_item_with_excerpt(base_input.clone(), None)
        .expect("create without excerpt");
    assert_eq!(
        store
            .get_item_detail(&scope_a, &no_excerpt_item.id, false)
            .expect("detail none")
            .expect("exists")
            .source_excerpt,
        None
    );

    // Create with exact raw excerpt; body differs from excerpt.
    let created = store
        .create_item_with_excerpt(base_input, Some(raw_excerpt.to_owned()))
        .expect("create with excerpt");
    assert_eq!(created.body, "试算不得作为报价");

    // Excerpt-only canary is NOT indexed/returned by list search or dialogue search.
    let list_hit = store
        .list_items(&ManageItemQuery {
            scope: scope_a.clone(),
            search_query: "EXCERPT_CANARY_DM22".to_owned(),
            include_muted: true,
            include_archived: true,
            page: PageRequest::default(),
        })
        .expect("list search");
    assert_eq!(list_hit.items, Vec::new());

    let dlg_hit = store
        .list_dialogue_candidates(&DialogueCandidateQuery {
            scope: DialogueScope::MatterAndGlobal {
                matter_id: matter_a.id,
            },
            search_query: "EXCERPT_CANARY_DM22".to_owned(),
            page: PageRequest::default(),
        })
        .expect("dialogue search");
    assert_eq!(dlg_hit.items, Vec::new());

    // Same-name matter B and SelfGlobal cannot read matter A's detail/excerpt.
    assert!(
        store
            .get_item_detail(&scope_b, &created.id, true)
            .expect("cross matter")
            .is_none()
    );
    assert!(
        store
            .get_item_detail(&ManageScope::SelfGlobal, &created.id, true)
            .expect("global")
            .is_none()
    );

    // Editing item body does NOT mutate saved source excerpt.
    let updated = store
        .update_item(UpdateItemInput {
            scope: scope_a.clone(),
            item_id: created.id.clone(),
            expected_rev: 1,
            category: MemoryCategory::Redline,
            title: "试算红线".to_owned(),
            body: "不可对外报价（已修订）".to_owned(),
        })
        .expect("update item");
    assert_eq!(updated.row_rev, 2);
    let detail_after_edit = store
        .get_item_detail(&scope_a, &created.id, false)
        .expect("detail after edit")
        .expect("exists");
    assert_eq!(detail_after_edit.item.body, "不可对外报价（已修订）");
    assert_eq!(
        detail_after_edit.source_excerpt.as_deref(),
        Some(raw_excerpt)
    );

    // Forget while reader holds WAL snapshot -> Pending; after release + retry -> Completed & canary scrubbed.
    let reader = open_raw_sqlite(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    );
    reader
        .execute_batch(
            "BEGIN DEFERRED; SELECT COUNT(*) FROM memory_source_excerpt;",
        )
        .expect("pin snapshot");
    let outcome = store
        .forget_item(ForgetItemInput {
            scope: scope_a.clone(),
            item_id: created.id.clone(),
            expected_rev: 2,
            include_archived: false,
        })
        .expect("forget item");
    assert_eq!(outcome.cleanup.state, CleanupState::Pending);
    assert!(
        store
            .get_item_detail(&scope_a, &created.id, true)
            .expect("gone after forget")
            .is_none()
    );
    drop(reader);
    let retried = store.retry_cleanup().expect("retry cleanup");
    assert_eq!(retried.state, CleanupState::Completed);
    assert_eq!(retried.wal_bytes, 0);
    drop(store);

    assert_no_canary_bytes(&db_path, &["EXCERPT_CANARY_DM22_翃"]);
    let reopened = MemoryStore::open(&db_path).expect("reopen after forget");
    assert_eq!(
        reopened.cleanup_status().expect("status").state,
        CleanupState::Completed
    );
    assert!(
        reopened
            .get_item_detail(&scope_a, &created.id, true)
            .expect("still gone")
            .is_none()
    );
    drop(reopened);

    // Verify exact row counts (only max_item has an excerpt; failed insert left 0 rows).
    let raw = open_raw_sqlite(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    );
    let item_count: i64 = raw
        .query_row("SELECT COUNT(*) FROM memory_item", [], |r| r.get(0))
        .expect("item count");
    let excerpt_count: i64 = raw
        .query_row("SELECT COUNT(*) FROM memory_source_excerpt", [], |r| {
            r.get(0)
        })
        .expect("excerpt count");
    assert_eq!(item_count, 2);
    assert_eq!(excerpt_count, 1);
}

#[test]
fn dm18_dm21_v3_upgrade_from_v2_usage_reserve_settle_and_cascade_forget() {
    use crate::schema::{
        INIT_V1_DDL, UPGRADE_V1_TO_V2_DDL,
        initialize_or_upgrade_schema_with_fault, verify_v2_schema,
    };

    let dir = ScratchDir::new("dm21-v3");
    let v2_db = dir.path("v2.sqlite");
    {
        let raw = open_raw_sqlite(
            &v2_db,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        raw.execute_batch(INIT_V1_DDL).expect("init v1");
        raw.execute_batch(UPGRADE_V1_TO_V2_DDL).expect("init v2");
        raw.execute_batch("PRAGMA user_version = 2;")
            .expect("set v2");
        raw.execute_batch(
            "INSERT INTO memory_subject(id,kind,name,archived,row_rev,created_at_ms,updated_at_ms)
                 VALUES('sub-m1','matter','青禾',0,1,10,10);
             INSERT INTO memory_item(id,subject_id,matter_id,category,title,body,status,row_rev,created_at_ms,updated_at_ms)
                 VALUES('mem-1','sub-m1','sub-m1','fact','报价','32万','active',1,10,10);
             INSERT INTO memory_source_excerpt(item_id,excerpt) VALUES('mem-1','32万原话');",
        )
        .expect("seed v2");
    }

    // Mid-DDL fault on v2 -> v3 leaves v2 untouched.
    {
        let mut raw = open_raw_sqlite(
            &v2_db,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        assert!(
            initialize_or_upgrade_schema_with_fault(&mut raw, |_| {
                Err(MemoryError::Validation {
                    reason: "injected v3 fault".to_owned(),
                })
            })
            .is_err()
        );
        let ver: u32 = raw
            .query_row("PRAGMA user_version;", [], |r| r.get(0))
            .expect("ver");
        assert_eq!(ver, 2);
        verify_v2_schema(&raw).expect("v2 intact");
    }

    let mut store = MemoryStore::open(&v2_db).expect("upgrade v2 -> v3");
    let scope = DialogueScope::Matter {
        matter_id: "sub-m1".to_owned(),
    };
    let mscope = ManageScope::Matter {
        matter_id: "sub-m1".to_owned(),
    };

    // Duplicate IDs, empty, and stale content/rev are all rejected with 0 rows written.
    let valid_ref = ConfirmedMemoryRef {
        item_id: "mem-1".to_owned(),
        expected_rev: 1,
        expected_title: "报价".to_owned(),
        expected_body: "32万".to_owned(),
    };
    assert!(
        store
            .reserve_memory_usage(ReserveUsageInput {
                scope: scope.clone(),
                turn_id: "turn-dup".to_owned(),
                session_id: "sess-1".to_owned(),
                items: vec![valid_ref.clone(), valid_ref.clone()],
            })
            .is_err()
    );
    assert!(
        store
            .reserve_memory_usage(ReserveUsageInput {
                scope: scope.clone(),
                turn_id: "turn-bad-body".to_owned(),
                session_id: "sess-1".to_owned(),
                items: vec![ConfirmedMemoryRef {
                    expected_body: "33万".to_owned(),
                    ..valid_ref.clone()
                }],
            })
            .is_err()
    );

    // Valid reservation creates `unknown` row; reusing same `turn_id` fails.
    let reserved = store
        .reserve_memory_usage(ReserveUsageInput {
            scope: scope.clone(),
            turn_id: "turn-1".to_owned(),
            session_id: "sess-1".to_owned(),
            items: vec![valid_ref.clone()],
        })
        .expect("reserve turn-1");
    assert_eq!(reserved.len(), 1);
    assert!(
        store
            .reserve_memory_usage(ReserveUsageInput {
                scope: scope.clone(),
                turn_id: "turn-1".to_owned(),
                session_id: "sess-1".to_owned(),
                items: vec![valid_ref.clone()],
            })
            .is_err()
    );

    // Settling once succeeds; second settlement updates 0 rows; settling back to unknown fails.
    let n1 = store
        .settle_memory_usage(SettleUsageInput {
            item_ids: vec!["mem-1".to_owned()],
            turn_id: "turn-1".to_owned(),
            session_id: "sess-1".to_owned(),
            outcome: MemoryUsageOutcome::Answered,
        })
        .expect("settle 1");
    assert_eq!(n1, 1);
    let n2 = store
        .settle_memory_usage(SettleUsageInput {
            item_ids: vec!["mem-1".to_owned()],
            turn_id: "turn-1".to_owned(),
            session_id: "sess-1".to_owned(),
            outcome: MemoryUsageOutcome::NotSent,
        })
        .expect("settle 2");
    assert_eq!(n2, 0);
    assert!(
        store
            .settle_memory_usage(SettleUsageInput {
                item_ids: vec!["mem-1".to_owned()],
                turn_id: "turn-1".to_owned(),
                session_id: "sess-1".to_owned(),
                outcome: MemoryUsageOutcome::Unknown,
            })
            .is_err()
    );

    // Reserve turn-2, forget item, verify CASCADE removes usage rows and late settle updates 0 rows (no UPSERT).
    let _ = store
        .reserve_memory_usage(ReserveUsageInput {
            scope,
            turn_id: "turn-2".to_owned(),
            session_id: "sess-1".to_owned(),
            items: vec![valid_ref],
        })
        .expect("reserve turn-2");
    store
        .forget_item(ForgetItemInput {
            scope: mscope,
            item_id: "mem-1".to_owned(),
            expected_rev: 1,
            include_archived: false,
        })
        .expect("forget");
    let late = store
        .settle_memory_usage(SettleUsageInput {
            item_ids: vec!["mem-1".to_owned()],
            turn_id: "turn-2".to_owned(),
            session_id: "sess-1".to_owned(),
            outcome: MemoryUsageOutcome::Answered,
        })
        .expect("late settle");
    assert_eq!(late, 0);
    drop(store);

    let raw = open_raw_sqlite(
        &v2_db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    );
    let usage_count: i64 = raw
        .query_row("SELECT COUNT(*) FROM memory_usage", [], |r| r.get(0))
        .expect("usage count");
    assert_eq!(usage_count, 0);
    let ver: u32 = raw
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .expect("v3");
    assert_eq!(ver, MEMORY_SCHEMA_VERSION);
}
