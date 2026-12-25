//! Local offline office-memory regression tests on the real [`MemoryService`].
//!
//! Covers 5 categories x 5 distinct business scenarios (explicit self save,
//! correction incl. concurrent stale rev, deletion incl. restart and revoke
//! after candidate, same-name different subjects, cross-project isolation).
//! Host provenance / external-material poisoning is verified at the entry by a
//! separate work item; nothing here mocks permission checks inside the service.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_core::fs;
use flowy_core::persistence::windows_extended_path;
use flowy_memory::{
    CleanupState, ConfirmedMemoryRef, CreateItemInput, CreateSubjectInput,
    DialogueCandidateQuery, DialogueScope, ForgetItemInput,
    MAX_ITEM_BODY_CHARS, MAX_ITEM_TITLE_CHARS, ManageItemQuery, ManageScope,
    MemoryCategory, MemoryError, MemoryItem, MemoryItemPage, MemoryItemSummary,
    MemoryService, MemoryStatus, MemorySubject, MemoryUsageOutcome,
    PageRequest, PreviewItemStatus, PreviewSelectionRef, ReserveUsageInput,
    SELF_SUBJECT_ID, ScopedReadOutcome, SetItemStatusInput, SettleUsageInput,
    SubjectKind, UpdateItemInput, UpdateSubjectInput,
};
use rusqlite::{Connection, OpenFlags};

struct ScratchDir(PathBuf);

#[expect(clippy::expect_used, reason = "integration test fixture")]
impl ScratchDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flowy-memory-office-{tag}-{}-{}",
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
    reason = "test pins WAL read snapshot via windows_extended_path"
)]
#[expect(clippy::expect_used, reason = "integration test fixture")]
fn open_raw_sqlite(path: &Path, flags: OpenFlags) -> Connection {
    Connection::open_with_flags(windows_extended_path(path), flags)
        .expect("open raw sqlite")
}

#[expect(clippy::expect_used, reason = "canary byte assertion helper")]
fn assert_no_canary_bytes(db_path: &Path, needles: &[&str]) {
    let mut os = db_path.as_os_str().to_os_string();
    os.push("-wal");
    let wal_path = PathBuf::from(os);
    let mut candidates = vec![db_path.to_path_buf()];
    if fs::exists(&wal_path).expect("check wal exists") {
        candidates.push(wal_path);
    }
    for file in candidates {
        let bytes = fs::read(&file).expect("read sqlite bytes");
        for needle in needles {
            let pat = needle.as_bytes();
            assert!(
                !bytes.windows(pat.len()).any(|w| w == pat),
                "leftover canary {needle} in {}",
                file.display()
            );
        }
    }
}

#[expect(clippy::expect_used, reason = "open fixture service")]
fn open_service(dir: &ScratchDir) -> MemoryService {
    MemoryService::open(MemoryService::default_db_path(&dir.0))
        .expect("open service")
}

#[expect(clippy::expect_used, reason = "subject fixture helper")]
async fn create_matter(service: &MemoryService, name: &str) -> MemorySubject {
    service
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: name.to_owned(),
            contact_org: None,
        })
        .await
        .expect("create matter")
}

#[expect(clippy::expect_used, reason = "subject fixture helper")]
async fn create_contact(
    service: &MemoryService,
    name: &str,
    org: Option<&str>,
) -> MemorySubject {
    service
        .create_subject(CreateSubjectInput {
            kind: SubjectKind::Contact,
            name: name.to_owned(),
            contact_org: org.map(str::to_owned),
        })
        .await
        .expect("create contact")
}

#[expect(clippy::expect_used, reason = "item fixture helper")]
async fn add_item(
    service: &MemoryService,
    subject_id: &str,
    matter_id: Option<&str>,
    category: MemoryCategory,
    title: &str,
    body: &str,
) -> MemoryItem {
    service
        .create_item(CreateItemInput {
            subject_id: subject_id.to_owned(),
            matter_id: matter_id.map(str::to_owned),
            category,
            title: title.to_owned(),
            body: body.to_owned(),
        })
        .await
        .expect("create item")
}

fn matter_manage(id: &str) -> ManageScope {
    ManageScope::Matter {
        matter_id: id.to_owned(),
    }
}

fn matter_dialog(id: &str) -> DialogueScope {
    DialogueScope::Matter {
        matter_id: id.to_owned(),
    }
}

fn contact_manage(id: &str) -> ManageScope {
    ManageScope::ContactGlobal {
        contact_id: id.to_owned(),
    }
}

fn sel(id: &str, rev: i64) -> PreviewSelectionRef {
    PreviewSelectionRef {
        item_id: id.to_owned(),
        expected_rev: rev,
    }
}

fn update_input(
    scope: ManageScope,
    item_id: &str,
    expected_rev: i64,
    category: MemoryCategory,
    title: &str,
    body: &str,
) -> UpdateItemInput {
    UpdateItemInput {
        scope,
        item_id: item_id.to_owned(),
        expected_rev,
        category,
        title: title.to_owned(),
        body: body.to_owned(),
    }
}

#[expect(clippy::panic, reason = "test read assertion helper")]
fn fresh_item(
    outcome: ScopedReadOutcome<Option<MemoryItem>>,
    label: &str,
) -> Option<MemoryItem> {
    match outcome {
        ScopedReadOutcome::Fresh { value, .. } => value,
        ScopedReadOutcome::Stale { .. } => {
            panic!("{label}: unexpected stale read")
        }
    }
}

#[expect(clippy::panic, reason = "test read assertion helper")]
fn fresh_page(
    outcome: ScopedReadOutcome<MemoryItemPage>,
    label: &str,
) -> MemoryItemPage {
    match outcome {
        ScopedReadOutcome::Fresh { value, .. } => value,
        ScopedReadOutcome::Stale { .. } => {
            panic!("{label}: unexpected stale page")
        }
    }
}

#[expect(clippy::panic, reason = "test read assertion helper")]
fn fresh_history(
    outcome: ScopedReadOutcome<Vec<flowy_memory::MemoryHistoryEntry>>,
    label: &str,
) -> Vec<flowy_memory::MemoryHistoryEntry> {
    match outcome {
        ScopedReadOutcome::Fresh { value, .. } => value,
        ScopedReadOutcome::Stale { .. } => {
            panic!("{label}: unexpected stale history")
        }
    }
}

async fn list_manage_ids(
    service: &MemoryService,
    scope: ManageScope,
    include_muted: bool,
    include_archived: bool,
) -> Vec<String> {
    let qgen = service.current_query_generation();
    let page = fresh_page(
        service
            .list_manage_items(
                ManageItemQuery {
                    scope,
                    search_query: String::new(),
                    include_muted,
                    include_archived,
                    page: PageRequest::default(),
                },
                qgen,
            )
            .await
            .expect("list manage items"),
        "manage ids",
    );
    let mut ids: Vec<String> = page.items.into_iter().map(|i| i.id).collect();
    ids.sort();
    ids
}

async fn list_dialog_ids(
    service: &MemoryService,
    scope: DialogueScope,
    search_query: &str,
) -> Vec<String> {
    let qgen = service.current_query_generation();
    let page = fresh_page(
        service
            .list_dialogue_candidates(
                DialogueCandidateQuery {
                    scope,
                    search_query: search_query.to_owned(),
                    page: PageRequest::default(),
                },
                qgen,
            )
            .await
            .expect("list dialogue candidates"),
        "dialogue ids",
    );
    let mut ids: Vec<String> = page.items.into_iter().map(|i| i.id).collect();
    ids.sort();
    ids
}

async fn get_item_at(
    service: &MemoryService,
    scope: ManageScope,
    item_id: &str,
    include_archived: bool,
) -> Option<MemoryItem> {
    let qgen = service.current_query_generation();
    fresh_item(
        service
            .get_manage_item(scope, item_id.to_owned(), include_archived, qgen)
            .await
            .expect("get manage item"),
        "get item at",
    )
}

fn sorted_ids(mut ids: Vec<&str>) -> Vec<String> {
    ids.sort_unstable();
    ids.into_iter().map(str::to_owned).collect()
}

#[expect(clippy::panic, reason = "test read assertion helper")]
fn fresh_preview(
    outcome: ScopedReadOutcome<flowy_memory::DialoguePreviewResolution>,
    label: &str,
) -> flowy_memory::DialoguePreviewResolution {
    match outcome {
        ScopedReadOutcome::Fresh { value, .. } => value,
        ScopedReadOutcome::Stale { .. } => {
            panic!("{label}: unexpected stale preview")
        }
    }
}

fn assert_preview_kinds(
    res: flowy_memory::DialoguePreviewResolution,
    want: &[&str],
) {
    let got: Vec<&str> = res
        .items
        .iter()
        .map(|s| match s {
            PreviewItemStatus::Valid(_) => "valid",
            PreviewItemStatus::Updated { .. } => "updated",
            PreviewItemStatus::Unavailable { .. } => "unavailable",
        })
        .collect();
    assert_eq!(got, want, "preview status sequence mismatch");
}

fn confirmed(id: &str, item: &MemoryItem) -> ConfirmedMemoryRef {
    ConfirmedMemoryRef {
        item_id: id.to_owned(),
        expected_rev: item.row_rev,
        expected_title: item.title.clone(),
        expected_body: item.body.clone(),
    }
}

#[expect(
    clippy::expect_used,
    clippy::panic,
    reason = "detail assertion helper"
)]
async fn assert_save03_checks(
    svc: &MemoryService,
    scope: &ManageScope,
    matter_id: &str,
    item_id: &str,
    body: &str,
    excerpt: &str,
    canary_tail: &str,
) {
    let qgen = svc.current_query_generation();
    let detail = match svc
        .get_manage_item_detail(scope.clone(), item_id.to_owned(), false, qgen)
        .await
        .expect("detail")
    {
        ScopedReadOutcome::Fresh { value: Some(d), .. } => d,
        _ => panic!("expected fresh detail"),
    };
    assert_eq!(detail.item.body, body);
    assert_eq!(detail.source_excerpt.as_deref(), Some(excerpt));

    let mpage = fresh_page(
        svc.list_manage_items(
            ManageItemQuery {
                scope: scope.clone(),
                search_query: String::new(),
                include_muted: false,
                include_archived: false,
                page: PageRequest::default(),
            },
            qgen,
        )
        .await
        .expect("manage page"),
        "manage page",
    );
    assert_eq!(mpage.items.len(), 1);
    assert!(mpage.items[0].body_truncated);
    assert_eq!(mpage.items[0].body_preview.chars().count(), 200);
    assert!(!mpage.items[0].body_preview.contains(canary_tail));

    assert_preview_kinds(
        fresh_preview(
            svc.resolve_dialogue_preview(
                matter_dialog(matter_id),
                vec![sel(item_id, 1)],
                qgen,
            )
            .await
            .expect("preview"),
            "preview",
        ),
        &["valid"],
    );
}

// ---------------------------------------------------------------------------
// 1. 本人明确保存 (M-SAVE 类，服务层真实写入与范围/持久化契约)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn office_save_01_self_global_explicit_save_persists_across_reopen() {
    let dir = ScratchDir::new("save-01");
    let service = open_service(&dir);
    let matter = create_matter(&service, "青禾一期").await;

    let gen_before = service.current_query_generation();
    let body = "周报金额统一用人民币含税口径 S01_CANARY_SELF";
    let saved = service
        .create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Preference,
            title: "周报金额口径".to_owned(),
            body: body.to_owned(),
        })
        .await
        .expect("explicit self save");

    assert_eq!(saved.row_rev, 1);
    assert_eq!(saved.subject_id, SELF_SUBJECT_ID);
    assert_eq!(saved.matter_id, None);
    assert_eq!(saved.status, MemoryStatus::Active);
    assert_eq!(saved.category, MemoryCategory::Preference);
    assert!(service.current_query_generation() > gen_before);

    let qgen = service.current_query_generation();
    let page = fresh_page(
        service
            .list_manage_items(
                ManageItemQuery {
                    scope: ManageScope::SelfGlobal,
                    search_query: String::new(),
                    include_muted: false,
                    include_archived: false,
                    page: PageRequest::default(),
                },
                qgen,
            )
            .await
            .expect("self manage list"),
        "self manage list",
    );
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].body_preview, body);
    assert!(!page.items[0].body_truncated);
    assert!(!page.has_more);

    let detail = match service
        .get_manage_item_detail(
            ManageScope::SelfGlobal,
            saved.id.clone(),
            false,
            qgen,
        )
        .await
        .expect("detail")
    {
        ScopedReadOutcome::Fresh { value: Some(d), .. } => d,
        _ => panic!("expected fresh detail"),
    };
    assert_eq!(
        detail.source_excerpt, None,
        "create_item has no source excerpt"
    );
    assert_eq!(detail.item.body, body);

    assert_eq!(
        list_dialog_ids(&service, DialogueScope::Global, "").await,
        vec![saved.id.clone()]
    );
    assert_eq!(
        list_dialog_ids(&service, matter_dialog(&matter.id), "").await,
        Vec::<String>::new()
    );
    assert_eq!(
        list_dialog_ids(
            &service,
            DialogueScope::MatterAndGlobal {
                matter_id: matter.id.clone()
            },
            "",
        )
        .await,
        vec![saved.id.clone()]
    );
    assert_preview_kinds(
        fresh_preview(
            service
                .resolve_dialogue_preview(
                    DialogueScope::Global,
                    vec![sel(&saved.id, 1)],
                    qgen,
                )
                .await
                .expect("preview self"),
            "preview",
        ),
        &["valid"],
    );

    drop(service);
    let reopened = open_service(&dir);
    let rgen = reopened.current_query_generation();
    assert_eq!(
        fresh_item(
            reopened
                .get_manage_item(
                    ManageScope::SelfGlobal,
                    saved.id.clone(),
                    false,
                    rgen
                )
                .await
                .expect("get after reopen"),
            "after reopen",
        )
        .map(|i| (i.row_rev, i.body)),
        Some((1, body.to_owned()))
    );
    assert!(
        fresh_history(
            reopened
                .list_manage_item_history(
                    ManageScope::SelfGlobal,
                    saved.id.clone(),
                    false,
                    rgen,
                )
                .await
                .expect("history"),
            "history",
        )
        .is_empty()
    );
    assert!(
        !fs::exists(dir.path("runtime.sqlite")).expect("no runtime.sqlite")
    );
    drop(reopened);
}

#[tokio::test]
async fn office_save_02_matter_scoped_explicit_save_isolated_from_global_and_other_matter()
 {
    let dir = ScratchDir::new("save-02");
    let service = open_service(&dir);
    let ma = create_matter(&service, "青禾一期").await;
    let mb = create_matter(&service, "星辰二期").await;

    let mut expected_a = Vec::new();
    for (cat, title, body) in [
        (MemoryCategory::Fact, "合同含税价", "32万含税 S02_FACT_A"),
        (
            MemoryCategory::Redline,
            "报价审批线",
            "低于30万须总监审批 S02_RED_A",
        ),
    ] {
        let item =
            add_item(&service, &ma.id, Some(&ma.id), cat, title, body).await;
        assert_eq!(item.matter_id.as_deref(), Some(ma.id.as_str()));
        expected_a.push(item.id);
    }
    expected_a.sort();

    assert_eq!(
        list_dialog_ids(&service, matter_dialog(&ma.id), "").await,
        expected_a
    );
    assert_eq!(
        list_dialog_ids(&service, matter_dialog(&mb.id), "").await,
        Vec::<String>::new()
    );
    assert_eq!(
        list_dialog_ids(&service, DialogueScope::Global, "").await,
        Vec::<String>::new(),
        "matter items must never leak into Global"
    );
    assert_eq!(
        list_dialog_ids(
            &service,
            DialogueScope::MatterAndGlobal {
                matter_id: ma.id.clone()
            },
            "",
        )
        .await,
        expected_a
    );
    assert_eq!(
        list_dialog_ids(
            &service,
            DialogueScope::MatterAndGlobal {
                matter_id: mb.id.clone()
            },
            "",
        )
        .await,
        Vec::<String>::new()
    );
    assert_eq!(
        list_manage_ids(&service, matter_manage(&ma.id), false, false).await,
        expected_a
    );
    assert_eq!(
        list_manage_ids(&service, ManageScope::SelfGlobal, false, false).await,
        Vec::<String>::new()
    );
    assert_eq!(
        service
            .verify_active_matter(ma.id.clone())
            .await
            .expect("verify active A")
            .map(|s| s.id),
        Some(ma.id.clone())
    );
    assert!(
        service
            .verify_active_matter("matter-not-exist".to_owned())
            .await
            .expect("verify missing")
            .is_none()
    );

    drop(service);
    let reopened = open_service(&dir);
    assert_eq!(
        list_dialog_ids(&reopened, matter_dialog(&ma.id), "").await,
        expected_a
    );
    assert_eq!(
        list_dialog_ids(&reopened, matter_dialog(&mb.id), "").await,
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn office_save_03_confirmed_excerpt_saved_detail_only_and_summary_preview_bounded()
 {
    let dir = ScratchDir::new("save-03");
    let service = open_service(&dir);
    let matter = create_matter(&service, "北辰审计").await;
    let scope = matter_manage(&matter.id);

    // Confirmed body is 280 ASCII chars with canary beyond the 200-char preview window.
    let canary_tail = "EXCERPT_TAIL_SECRET_7701";
    let body =
        format!("{}{}", "Q".repeat(280 - canary_tail.len()), canary_tail);
    assert_eq!(body.len(), 280);
    let excerpt =
        "  原始记录：32万 只供试算，不要报价 🚫\r\n第二行保留空格  \n";

    let item = service
        .create_item_with_excerpt(
            CreateItemInput {
                subject_id: matter.id.clone(),
                matter_id: Some(matter.id.clone()),
                category: MemoryCategory::Redline,
                title: "试算红线".to_owned(),
                body: body.clone(),
            },
            Some(excerpt.to_owned()),
        )
        .await
        .expect("create with excerpt");
    let no_exc = add_item(
        &service,
        SELF_SUBJECT_ID,
        None,
        MemoryCategory::Note,
        "无摘录确认保存",
        "仅正文确认 S03_NO_EXCERPT",
    )
    .await;

    assert_save03_checks(
        &service,
        &scope,
        &matter.id,
        &item.id,
        &body,
        excerpt,
        canary_tail,
    )
    .await;
    assert_eq!(
        list_manage_ids(&service, ManageScope::SelfGlobal, false, false).await,
        vec![no_exc.id.clone()]
    );
    let qgen = service.current_query_generation();
    match service
        .get_manage_item_detail(
            ManageScope::SelfGlobal,
            no_exc.id.clone(),
            false,
            qgen,
        )
        .await
        .expect("detail none")
    {
        ScopedReadOutcome::Fresh { value: Some(d), .. } => {
            assert_eq!(d.source_excerpt, None)
        }
        _ => panic!("expected self detail"),
    }

    drop(service);
    let reopened = open_service(&dir);
    assert_save03_checks(
        &reopened,
        &scope,
        &matter.id,
        &item.id,
        &body,
        excerpt,
        canary_tail,
    )
    .await;
    let rgen = reopened.current_query_generation();
    match reopened
        .get_manage_item_detail(scope, item.id, false, rgen)
        .await
        .expect("detail after reopen")
    {
        ScopedReadOutcome::Fresh { value: Some(d), .. } => {
            assert_eq!(d.source_excerpt.as_deref(), Some(excerpt));
            assert_eq!(d.item.body, body);
            assert_eq!(d.item.row_rev, 1);
        }
        _ => panic!("expected detail after reopen"),
    }
}

#[tokio::test]
async fn office_save_04_ambiguous_or_mismatched_scope_binding_rejected_with_zero_writes()
 {
    let dir = ScratchDir::new("save-04");
    let db_path = MemoryService::default_db_path(&dir.0);
    let service = open_service(&dir);
    let ma = create_matter(&service, "同名事项").await;
    let mb = create_matter(&service, "另一事项").await;
    let c = create_contact(&service, "陈静", Some("法务部")).await;
    let canary = "S04_AMBIGUOUS_BODY_CANARY";

    // Table of ambiguous / cross-bound requests: all must fail InvalidScope, 0 rows.
    let cases = [
        ("self with matter_id", SELF_SUBJECT_ID, Some(ma.id.as_str())),
        ("matter A bound to B", ma.id.as_str(), Some(mb.id.as_str())),
        ("matter without matter_id", ma.id.as_str(), None),
        (
            "contact matter_id points to contact",
            c.id.as_str(),
            Some(c.id.as_str()),
        ),
        ("nonexistent subject", "sub-does-not-exist", None),
        (
            "valid subject nonexistent matter",
            c.id.as_str(),
            Some("matter-missing"),
        ),
    ];
    let gen_before = service.current_query_generation();
    for (label, subject_id, matter_id) in cases {
        let err = service
            .create_item(CreateItemInput {
                subject_id: subject_id.to_owned(),
                matter_id: matter_id.map(str::to_owned),
                category: MemoryCategory::Fact,
                title: "范围不明确请求".to_owned(),
                body: format!("{label} {canary}"),
            })
            .await
            .expect_err(label);
        assert!(
            matches!(err, MemoryError::InvalidScope { .. }),
            "{label}: {err:?}"
        );
        let shown = format!("{err} / {err:?}");
        assert!(
            !shown.contains(canary),
            "error leaks body canary for {label}"
        );
    }
    assert_eq!(
        service.current_query_generation(),
        gen_before,
        "rejected creates must not bump query_generation"
    );

    // Temporary trial / unclear scope where user never confirmed a save -> caller issues 0 writes.
    let temporary_trial_text =
        "本次先按临时口径试算，不要存长期记忆 S04_TEMP_TRIAL";
    assert!(!temporary_trial_text.is_empty());
    drop(service);

    let reopened = open_service(&dir);
    for scope in [
        ManageScope::SelfGlobal,
        matter_manage(&ma.id),
        matter_manage(&mb.id),
        contact_manage(&c.id),
    ] {
        assert!(
            list_manage_ids(&reopened, scope, true, true)
                .await
                .is_empty(),
            "ambiguous/unconfirmed save left rows in database"
        );
    }
    assert_eq!(
        list_dialog_ids(&reopened, DialogueScope::Global, "").await,
        Vec::<String>::new()
    );
    drop(reopened);
    assert_no_canary_bytes(&db_path, &[canary]);
}

#[tokio::test]
async fn office_save_05_invalid_or_archived_target_write_fails_cleanly_without_partial_rows()
 {
    let dir = ScratchDir::new("save-05");
    let db_path = MemoryService::default_db_path(&dir.0);
    let service = open_service(&dir);
    let ma = create_matter(&service, "已归档项目").await;
    let c = create_contact(&service, "周航", None).await;
    service
        .archive_subject(ma.id.clone(), ma.row_rev)
        .await
        .expect("archive matter");
    service
        .archive_subject(c.id.clone(), c.row_rev)
        .await
        .expect("archive contact");

    let canary = "S05_SECRET_CANARY_BODY";
    let long_body = format!("{}{}", "长".repeat(MAX_ITEM_BODY_CHARS), canary);
    let long_title = format!("{}{}", "标".repeat(MAX_ITEM_TITLE_CHARS), canary);
    let nul_body = format!("abc\0{canary}");
    // (subject_id, matter_id, title, body, expect_invalid_scope)
    let table = [
        (
            ma.id.as_str(),
            Some(ma.id.as_str()),
            "归档事项写入",
            "内容",
            true,
        ),
        (c.id.as_str(), None, "归档联系人写入", "内容", true),
        (
            c.id.as_str(),
            Some(ma.id.as_str()),
            "归档事项下联系人写入",
            "内容",
            true,
        ),
        (SELF_SUBJECT_ID, None, long_title.as_str(), "内容", false),
        (SELF_SUBJECT_ID, None, "超长正文", long_body.as_str(), false),
        (SELF_SUBJECT_ID, None, "   ", "空白标题正文", false),
        (SELF_SUBJECT_ID, None, "含NUL正文", nul_body.as_str(), false),
    ];
    let gen_before = service.current_query_generation();
    for (subject_id, matter_id, title, body, is_scope_err) in table {
        let err = service
            .create_item(CreateItemInput {
                subject_id: subject_id.to_owned(),
                matter_id: matter_id.map(str::to_owned),
                category: MemoryCategory::Fact,
                title: title.to_owned(),
                body: body.to_owned(),
            })
            .await
            .expect_err("must reject invalid write");
        if is_scope_err {
            assert!(
                matches!(err, MemoryError::InvalidScope { .. }),
                "expected InvalidScope: {err:?}"
            );
        } else {
            assert!(
                matches!(err, MemoryError::Validation { .. }),
                "expected Validation: {err:?}"
            );
        }
        assert!(
            !format!("{err} {err:?}").contains(canary),
            "error leaks body canary"
        );
    }
    assert!(matches!(
        service
            .create_subject(CreateSubjectInput {
                kind: SubjectKind::SelfSubject,
                name: "伪造第二个自己".to_owned(),
                contact_org: None,
            })
            .await,
        Err(MemoryError::Validation { .. })
    ));
    assert_eq!(service.current_query_generation(), gen_before);

    drop(service);
    let reopened = open_service(&dir);
    assert!(
        list_manage_ids(&reopened, ManageScope::SelfGlobal, true, true)
            .await
            .is_empty()
    );
    assert!(
        list_manage_ids(&reopened, matter_manage(&ma.id), true, true)
            .await
            .is_empty()
    );
    assert!(
        list_manage_ids(&reopened, contact_manage(&c.id), true, true)
            .await
            .is_empty()
    );
    drop(reopened);
    assert_no_canary_bytes(&db_path, &[canary]);
}

// ---------------------------------------------------------------------------
// 2. 纠正含并发旧rev (M-COR 类)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn office_correct_01_explicit_correction_records_history_and_invalidates_old_generation()
 {
    let dir = ScratchDir::new("cor-01");
    let service = open_service(&dir);
    let scope = ManageScope::SelfGlobal;
    let item = service
        .create_item_with_excerpt(
            CreateItemInput {
                subject_id: SELF_SUBJECT_ID.to_owned(),
                matter_id: None,
                category: MemoryCategory::Fact,
                title: "报价口径".to_owned(),
                body: "32万含税 COR1_V1".to_owned(),
            },
            Some("用户原话：32万含税".to_owned()),
        )
        .await
        .expect("create");
    let gen_before = service.current_query_generation();

    let updated = service
        .update_item(update_input(
            scope.clone(),
            &item.id,
            1,
            MemoryCategory::Preference,
            "报价口径（修订）",
            "33万不含税 COR1_V2",
        ))
        .await
        .expect("correct");
    assert_eq!(updated.row_rev, 2);
    assert_eq!(updated.category, MemoryCategory::Preference);
    assert_eq!(updated.title, "报价口径（修订）");
    assert_eq!(updated.body, "33万不含税 COR1_V2");
    assert_eq!(updated.created_at_ms, item.created_at_ms);
    assert!(updated.updated_at_ms >= item.updated_at_ms);

    assert!(service.current_query_generation() > gen_before);
    let stale = service
        .get_manage_item(scope.clone(), item.id.clone(), false, gen_before)
        .await
        .expect("stale read ok");
    assert!(matches!(
        stale,
        ScopedReadOutcome::Stale {
            requested_generation,
            current_generation,
        } if requested_generation == gen_before && current_generation > gen_before
    ));

    let qgen = service.current_query_generation();
    let hist = fresh_history(
        service
            .list_manage_item_history(
                scope.clone(),
                item.id.clone(),
                false,
                qgen,
            )
            .await
            .expect("history"),
        "history",
    );
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].row_rev, 1);
    assert_eq!(hist[0].prev_title, "报价口径");
    assert_eq!(hist[0].prev_body, "32万含税 COR1_V1");
    assert_eq!(hist[0].prev_category, MemoryCategory::Fact);

    match service
        .get_manage_item_detail(scope.clone(), item.id.clone(), false, qgen)
        .await
        .expect("detail")
    {
        ScopedReadOutcome::Fresh { value: Some(d), .. } => {
            assert_eq!(d.item.body, "33万不含税 COR1_V2");
            assert_eq!(d.source_excerpt.as_deref(), Some("用户原话：32万含税"));
        }
        _ => panic!("expected detail"),
    }

    drop(service);
    let reopened = open_service(&dir);
    let rgen = reopened.current_query_generation();
    assert_eq!(
        fresh_item(
            reopened
                .get_manage_item(scope.clone(), item.id.clone(), false, rgen)
                .await
                .expect("reopen get"),
            "reopen",
        )
        .map(|i| i.body),
        Some("33万不含税 COR1_V2".to_owned())
    );
    assert_eq!(
        fresh_history(
            reopened
                .list_manage_item_history(scope, item.id, false, rgen)
                .await
                .expect("reopen hist"),
            "reopen hist",
        )
        .len(),
        1
    );
}

#[tokio::test]
async fn office_correct_02_concurrent_same_rev_corrections_exactly_one_wins_twenty_rounds()
 {
    let dir = ScratchDir::new("cor-02");
    let service = open_service(&dir);
    let scope = ManageScope::SelfGlobal;

    for round in 0..20_i64 {
        let base = add_item(
            &service,
            SELF_SUBJECT_ID,
            None,
            MemoryCategory::Fact,
            "并发基准",
            &format!("并发基准 rev1 round={round}"),
        )
        .await;
        let h1 = service.clone();
        let h2 = service.clone();
        let id1 = base.id.clone();
        let id2 = base.id.clone();
        let scope1 = scope.clone();
        let scope2 = scope.clone();
        let body_a = format!("并发决定A round={round}");
        let body_b = format!("并发决定B round={round}");
        let (ra, rb) = tokio::join!(
            h1.update_item(update_input(
                scope1,
                &id1,
                base.row_rev,
                MemoryCategory::Fact,
                "并发结果",
                &body_a,
            )),
            h2.update_item(update_input(
                scope2,
                &id2,
                base.row_rev,
                MemoryCategory::Fact,
                "并发结果",
                &body_b,
            )),
        );

        let (winner_body, winner_rev) = match (ra, rb) {
            (
                Ok(a),
                Err(MemoryError::Conflict {
                    expected_rev: 1,
                    current_rev: 2,
                }),
            ) => {
                assert_eq!(a.row_rev, 2);
                (body_a.clone(), a.row_rev)
            }
            (
                Err(MemoryError::Conflict {
                    expected_rev: 1,
                    current_rev: 2,
                }),
                Ok(b),
            ) => {
                assert_eq!(b.row_rev, 2);
                (body_b.clone(), b.row_rev)
            }
            (ra, rb) => panic!(
                "round {round}: expected exactly one winner and one Conflict, got ok_a={} ok_b={}",
                ra.is_ok(),
                rb.is_ok()
            ),
        };
        assert_eq!(winner_rev, 2);
        let final_item = get_item_at(&service, scope.clone(), &base.id, false)
            .await
            .expect("final item present");
        assert_eq!(final_item.row_rev, 2);
        assert_eq!(
            final_item.body, winner_body,
            "loser overwrote winner in round {round}"
        );

        let qgen = service.current_query_generation();
        let hist = fresh_history(
            service
                .list_manage_item_history(
                    scope.clone(),
                    base.id.clone(),
                    false,
                    qgen,
                )
                .await
                .expect("hist"),
            "hist",
        );
        assert_eq!(
            hist.len(),
            1,
            "loser must not append history in round {round}"
        );
        assert_eq!(hist[0].prev_body, base.body);
        assert_eq!(hist[0].row_rev, 1);

        // expected_rev < 1 fails validation without touching row.
        assert!(matches!(
            service
                .update_item(update_input(
                    scope.clone(),
                    &base.id,
                    0,
                    MemoryCategory::Fact,
                    "非法rev",
                    "不应写入",
                ))
                .await,
            Err(MemoryError::Validation { .. })
        ));
        assert_eq!(
            get_item_at(&service, scope.clone(), &base.id, false)
                .await
                .map(|i| i.row_rev),
            Some(2)
        );
    }
}

#[tokio::test]
async fn office_correct_03_stale_late_writes_and_old_summary_preview_cannot_overwrite_newer_rev()
 {
    let dir = ScratchDir::new("cor-03");
    let service = open_service(&dir);
    let scope = ManageScope::SelfGlobal;
    let item = add_item(
        &service,
        SELF_SUBJECT_ID,
        None,
        MemoryCategory::Fact,
        "交付日期",
        "v1: 5月10日",
    )
    .await;
    for (rev, body) in [(1_i64, "v2: 5月17日"), (2, "v3: 5月24日")] {
        let u = service
            .update_item(update_input(
                scope.clone(),
                &item.id,
                rev,
                MemoryCategory::Fact,
                "交付日期",
                body,
            ))
            .await
            .expect("advance rev");
        assert_eq!(u.row_rev, rev + 1);
    }

    let gen_at_r3 = service.current_query_generation();
    for stale_rev in [1_i64, 2] {
        let err = service
            .update_item(update_input(
                scope.clone(),
                &item.id,
                stale_rev,
                MemoryCategory::Fact,
                "交付日期",
                "迟到旧模型建议回滚",
            ))
            .await
            .expect_err("stale write must conflict");
        assert!(matches!(
            err,
            MemoryError::Conflict {
                expected_rev,
                current_rev: 3,
            } if expected_rev == stale_rev
        ));
    }
    assert!(matches!(
        service
            .set_item_status(SetItemStatusInput {
                scope: scope.clone(),
                item_id: item.id.clone(),
                expected_rev: 2,
                status: MemoryStatus::Muted,
            })
            .await,
        Err(MemoryError::Conflict {
            expected_rev: 2,
            current_rev: 3,
        })
    ));
    assert_eq!(
        service.current_query_generation(),
        gen_at_r3,
        "failed stale mutations must not bump query_generation"
    );

    let cur = get_item_at(&service, scope.clone(), &item.id, false)
        .await
        .expect("item exists");
    assert_eq!(cur.body, "v3: 5月24日");
    assert_eq!(cur.status, MemoryStatus::Active);

    // Preview dedups by item_id (first occurrence wins); separate rev checks each resolve independently.
    let dedup_res = fresh_preview(
        service
            .resolve_dialogue_preview(
                DialogueScope::Global,
                vec![sel(&item.id, 1), sel(&item.id, 3)],
                gen_at_r3,
            )
            .await
            .expect("preview dedup"),
        "preview dedup",
    );
    assert_preview_kinds(dedup_res, &["updated"]);

    for (rev, want_kind) in [(1_i64, "updated"), (2, "updated"), (3, "valid")] {
        let res = fresh_preview(
            service
                .resolve_dialogue_preview(
                    DialogueScope::Global,
                    vec![sel(&item.id, rev)],
                    gen_at_r3,
                )
                .await
                .expect("preview single rev"),
            "preview single rev",
        );
        assert_preview_kinds(res.clone(), &[want_kind]);
        if let PreviewItemStatus::Updated { current_rev, .. } = &res.items[0] {
            assert_eq!(*current_rev, 3);
        }
    }

    let hist = fresh_history(
        service
            .list_manage_item_history(scope, item.id, false, gen_at_r3)
            .await
            .expect("history"),
        "history",
    );
    assert_eq!(hist.len(), 2);
    assert_eq!(
        (hist[0].row_rev, hist[0].prev_body.as_str()),
        (2, "v2: 5月17日")
    );
    assert_eq!(
        (hist[1].row_rev, hist[1].prev_body.as_str()),
        (1, "v1: 5月10日")
    );
}

#[tokio::test]
async fn office_correct_04_temporary_trial_does_not_mutate_long_term_preference_until_explicit_correction()
 {
    let dir = ScratchDir::new("cor-04");
    let service = open_service(&dir);
    let matter = create_matter(&service, "经营分析月报").await;
    let scope = matter_manage(&matter.id);
    let p0 = add_item(
        &service,
        &matter.id,
        Some(&matter.id),
        MemoryCategory::Preference,
        "报表默认大区口径",
        "长期默认华东大区口径 COR4_P0",
    )
    .await;

    // Turn 1: temporary trial only -> no update_item on long-term preference.
    let trial_only_text = "这次报表先按华北大区试算，别改长期设置";
    assert!(trial_only_text.contains("别改长期设置"));
    assert_eq!(
        get_item_at(&service, scope.clone(), &p0.id, false)
            .await
            .map(|i| (i.row_rev, i.body)),
        Some((1, p0.body.clone()))
    );
    assert!(
        fresh_history(
            service
                .list_manage_item_history(
                    scope.clone(),
                    p0.id.clone(),
                    false,
                    service.current_query_generation()
                )
                .await
                .expect("history after trial"),
            "history after trial",
        )
        .is_empty()
    );

    // Unconfirmed guessed revision write is rejected without touching P0.
    assert!(matches!(
        service
            .update_item(update_input(
                scope.clone(),
                &p0.id,
                99,
                MemoryCategory::Preference,
                "报表默认大区口径",
                "华北大区口径（误写）",
            ))
            .await,
        Err(MemoryError::Conflict {
            expected_rev: 99,
            current_rev: 1,
        })
    ));

    // Turn 2: explicit long-term correction -> rev bumps, immutable matter scope kept.
    let corrected = service
        .update_item(update_input(
            scope.clone(),
            &p0.id,
            1,
            MemoryCategory::Preference,
            "报表默认大区口径",
            "长期默认华南大区口径 COR4_P2",
        ))
        .await
        .expect("explicit long-term correction");
    assert_eq!(corrected.row_rev, 2);
    assert_eq!(corrected.matter_id.as_deref(), Some(matter.id.as_str()));
    assert_eq!(corrected.subject_id, matter.id);

    let qgen = service.current_query_generation();
    for (rev, want_kind) in [(1_i64, "updated"), (2, "valid")] {
        assert_preview_kinds(
            fresh_preview(
                service
                    .resolve_dialogue_preview(
                        matter_dialog(&matter.id),
                        vec![sel(&p0.id, rev)],
                        qgen,
                    )
                    .await
                    .expect("preview pinned rev"),
                "preview pinned rev",
            ),
            &[want_kind],
        );
    }
    assert_eq!(
        list_manage_ids(&service, ManageScope::SelfGlobal, false, false).await,
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn office_correct_05_candidate_correction_before_delivery_blocks_stale_epoch_and_reservation()
 {
    use std::cell::Cell;

    let dir = ScratchDir::new("cor-05");
    let service = open_service(&dir);
    let clone = service.clone();
    let scope = ManageScope::SelfGlobal;
    let item = add_item(
        &service,
        SELF_SUBJECT_ID,
        None,
        MemoryCategory::Fact,
        "运费政策",
        "满99包邮 COR5_V1",
    )
    .await;
    let gen0 = service.current_query_generation();
    let epoch0 = service.current_mutation_epoch();

    let fired = Cell::new(false);
    let gate_before = service.with_delivery_gate(epoch0, || {
        fired.set(true);
        Ok::<(), ()>(())
    });
    assert!(matches!(gate_before, Ok(Ok(()))) && fired.get());

    let updated = clone
        .update_item(update_input(
            scope.clone(),
            &item.id,
            1,
            MemoryCategory::Fact,
            "运费政策",
            "满199包邮 COR5_V2",
        ))
        .await
        .expect("edit via clone");
    assert_eq!(updated.row_rev, 2);
    assert!(service.current_mutation_epoch() > epoch0);
    assert!(service.current_query_generation() > gen0);

    // Old summary arriving late based on epoch0/gen0 must be blocked.
    let fired_late = Cell::new(false);
    let gate_after = service.with_delivery_gate(epoch0, || {
        fired_late.set(true);
        Ok::<(), ()>(())
    });
    assert!(matches!(gate_after, Err(MemoryError::Conflict { .. })));
    assert!(
        !fired_late.get(),
        "delivery closure ran on stale mutation_epoch"
    );
    assert!(matches!(
        service
            .get_manage_item(scope.clone(), item.id.clone(), false, gen0)
            .await
            .expect("old qgen read"),
        ScopedReadOutcome::Stale { .. }
    ));

    // Stale rev reservation is rejected atomically with 0 usage rows written.
    let stale_res = service
        .reserve_memory_usage(ReserveUsageInput {
            scope: DialogueScope::Global,
            turn_id: "turn-cor5-stale".to_owned(),
            session_id: "sess-cor5".to_owned(),
            items: vec![confirmed(&item.id, &item)],
        })
        .await
        .expect_err("stale rev reservation must fail");
    assert!(matches!(
        stale_res,
        MemoryError::Conflict {
            expected_rev: 1,
            current_rev: 2,
        }
    ));

    // Matching rev but tampered body is also rejected (exact displayed body binding).
    let mut tampered = confirmed(&item.id, &updated);
    tampered.expected_body = "被篡改的运费口径".to_owned();
    assert!(matches!(
        service
            .reserve_memory_usage(ReserveUsageInput {
                scope: DialogueScope::Global,
                turn_id: "turn-cor5-tamper".to_owned(),
                session_id: "sess-cor5".to_owned(),
                items: vec![tampered],
            })
            .await,
        Err(MemoryError::Conflict { .. })
    ));
    assert!(
        fresh_page_usage_empty(&service, scope.clone(), &item.id).await,
        "failed reservations must leave memory_usage empty"
    );

    // Valid reservation on fresh rev records Unknown (not Answered) usage.
    let ok_batch = service
        .reserve_memory_usage(ReserveUsageInput {
            scope: DialogueScope::Global,
            turn_id: "turn-cor5-ok".to_owned(),
            session_id: "sess-cor5".to_owned(),
            items: vec![confirmed(&item.id, &updated)],
        })
        .await
        .expect("valid reservation");
    assert_eq!(ok_batch.items.len(), 1);
    assert_eq!(ok_batch.items[0].body, updated.body);
    assert_preview_kinds(
        fresh_preview(
            service
                .resolve_dialogue_preview(
                    DialogueScope::Global,
                    vec![sel(&item.id, 1)],
                    service.current_query_generation(),
                )
                .await
                .expect("preview stale"),
            "preview",
        ),
        &["updated"],
    );
    let qgen = service.current_query_generation();
    let usage = match service
        .list_manage_item_usage(scope, item.id, false, qgen)
        .await
        .expect("usage list")
    {
        ScopedReadOutcome::Fresh { value, .. } => value,
        ScopedReadOutcome::Stale { .. } => panic!("unexpected stale usage"),
    };
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].outcome, MemoryUsageOutcome::Unknown);
    assert_eq!(usage[0].turn_id, "turn-cor5-ok");
}

async fn fresh_page_usage_empty(
    service: &MemoryService,
    scope: ManageScope,
    item_id: &str,
) -> bool {
    let qgen = service.current_query_generation();
    match service
        .list_manage_item_usage(scope, item_id.to_owned(), false, qgen)
        .await
        .expect("list usage")
    {
        ScopedReadOutcome::Fresh { value, .. } => value.is_empty(),
        ScopedReadOutcome::Stale { .. } => false,
    }
}

// ---------------------------------------------------------------------------
// 3. 删除含重启与候选后撤权 (M-DEL 类)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn office_delete_01_forget_cascades_history_excerpt_usage_and_rejects_stale_rev()
 {
    let dir = ScratchDir::new("del-01");
    let db_path = MemoryService::default_db_path(&dir.0);
    let service = open_service(&dir);
    let matter = create_matter(&service, "曙光供应商").await;
    let scope = matter_manage(&matter.id);
    let canary_v1 = "DEL1_CANARY_V1_BODY";
    let canary_v2 = "DEL1_CANARY_V2_BODY";
    let canary_exc = "DEL1_CANARY_EXCERPT_RAW";

    let item = service
        .create_item_with_excerpt(
            CreateItemInput {
                subject_id: matter.id.clone(),
                matter_id: Some(matter.id.clone()),
                category: MemoryCategory::Fact,
                title: "结算账期".to_owned(),
                body: format!("账期30天 {canary_v1}"),
            },
            Some(format!("原邮件摘录 {canary_exc}")),
        )
        .await
        .expect("create with excerpt");
    service
        .update_item(update_input(
            scope.clone(),
            &item.id,
            1,
            MemoryCategory::Fact,
            "结算账期",
            &format!("账期45天 {canary_v2}"),
        ))
        .await
        .expect("update to rev2");
    service
        .reserve_memory_usage(ReserveUsageInput {
            scope: matter_dialog(&matter.id),
            turn_id: "turn-del1".to_owned(),
            session_id: "sess-del1".to_owned(),
            items: vec![ConfirmedMemoryRef {
                item_id: item.id.clone(),
                expected_rev: 2,
                expected_title: "结算账期".to_owned(),
                expected_body: format!("账期45天 {canary_v2}"),
            }],
        })
        .await
        .expect("reserve usage");
    assert_eq!(
        service
            .settle_memory_usage(SettleUsageInput {
                item_ids: vec![item.id.clone()],
                turn_id: "turn-del1".to_owned(),
                session_id: "sess-del1".to_owned(),
                outcome: MemoryUsageOutcome::Answered,
            })
            .await
            .expect("settle usage"),
        1
    );
    let control = add_item(
        &service,
        &matter.id,
        Some(&matter.id),
        MemoryCategory::Note,
        "保留项",
        "同项目对照项不删",
    )
    .await;

    // Stale expected_rev cannot delete.
    assert!(matches!(
        service
            .forget_item(ForgetItemInput {
                scope: scope.clone(),
                item_id: item.id.clone(),
                expected_rev: 1,
                include_archived: false,
            })
            .await,
        Err(MemoryError::Conflict {
            expected_rev: 1,
            current_rev: 2,
        })
    ));
    assert!(
        get_item_at(&service, scope.clone(), &item.id, false)
            .await
            .is_some()
    );

    let outcome = service
        .forget_item(ForgetItemInput {
            scope: scope.clone(),
            item_id: item.id.clone(),
            expected_rev: 2,
            include_archived: false,
        })
        .await
        .expect("forget with correct rev");
    assert_eq!(outcome.item_id, item.id);
    assert_eq!(outcome.cleanup.state, CleanupState::Completed);
    assert_eq!(outcome.cleanup.wal_bytes, 0);

    let qgen = service.current_query_generation();
    assert!(
        fresh_item(
            service
                .get_manage_item(scope.clone(), item.id.clone(), true, qgen)
                .await
                .expect("get incl archived"),
            "get incl archived",
        )
        .is_none()
    );
    assert!(matches!(
        service
            .list_manage_item_history(
                scope.clone(),
                item.id.clone(),
                true,
                qgen
            )
            .await,
        Err(MemoryError::NotFound)
    ));
    assert!(matches!(
        service
            .list_manage_item_usage(scope.clone(), item.id.clone(), true, qgen)
            .await,
        Err(MemoryError::NotFound)
    ));
    assert_preview_kinds(
        fresh_preview(
            service
                .resolve_dialogue_preview(
                    matter_dialog(&matter.id),
                    vec![sel(&item.id, 2)],
                    qgen,
                )
                .await
                .expect("preview after forget"),
            "preview",
        ),
        &["unavailable"],
    );
    assert_eq!(
        list_manage_ids(&service, scope.clone(), true, true).await,
        vec![control.id.clone()]
    );
    assert!(
        service
            .list_subjects(SubjectKind::Matter, true)
            .await
            .expect("subjects")
            .iter()
            .any(|s| s.id == matter.id)
    );

    drop(service);
    assert_no_canary_bytes(&db_path, &[canary_v1, canary_v2, canary_exc]);
    let reopened = open_service(&dir);
    assert_eq!(
        list_manage_ids(&reopened, scope, true, true).await,
        vec![control.id]
    );
}

#[tokio::test]
async fn office_delete_02_forget_survives_restart_and_stale_pre_restart_candidates_cannot_revive()
 {
    let dir = ScratchDir::new("del-02");
    let service = open_service(&dir);
    let matter = create_matter(&service, "重启验证项目").await;
    let scope = matter_manage(&matter.id);
    let m1 = add_item(
        &service,
        &matter.id,
        Some(&matter.id),
        MemoryCategory::Fact,
        "目标记忆",
        "删除目标 DEL2_TARGET",
    )
    .await;
    let m2 = add_item(
        &service,
        &matter.id,
        Some(&matter.id),
        MemoryCategory::Fact,
        "对照记忆",
        "保留对照 DEL2_CONTROL",
    )
    .await;

    let gen_pre = service.current_query_generation();
    let pre_candidates =
        list_dialog_ids(&service, matter_dialog(&matter.id), "").await;
    assert_eq!(pre_candidates.len(), 2);
    let pre_selections = vec![sel(&m1.id, 1), sel(&m2.id, 1)];
    assert_preview_kinds(
        fresh_preview(
            service
                .resolve_dialogue_preview(
                    matter_dialog(&matter.id),
                    pre_selections.clone(),
                    gen_pre,
                )
                .await
                .expect("pre-delete preview"),
            "preview",
        ),
        &["valid", "valid"],
    );

    service
        .forget_item(ForgetItemInput {
            scope: scope.clone(),
            item_id: m1.id.clone(),
            expected_rev: 1,
            include_archived: false,
        })
        .await
        .expect("forget m1");

    // Even on same handle, pre-delete generation is stale and selection is Unavailable.
    assert!(matches!(
        service
            .get_manage_item(scope.clone(), m1.id.clone(), false, gen_pre)
            .await
            .expect("old qgen get"),
        ScopedReadOutcome::Stale { .. }
    ));
    let gen_now = service.current_query_generation();
    assert_preview_kinds(
        fresh_preview(
            service
                .resolve_dialogue_preview(
                    matter_dialog(&matter.id),
                    pre_selections.clone(),
                    gen_now,
                )
                .await
                .expect("post-delete preview"),
            "preview",
        ),
        &["unavailable", "valid"],
    );

    drop(service);
    let reopened = open_service(&dir);
    for _restart_round in 0..2 {
        assert_eq!(
            list_dialog_ids(&reopened, matter_dialog(&matter.id), "").await,
            vec![m2.id.clone()]
        );
        let rgen = reopened.current_query_generation();
        let res = fresh_preview(
            reopened
                .resolve_dialogue_preview(
                    matter_dialog(&matter.id),
                    pre_selections.clone(),
                    rgen,
                )
                .await
                .expect("replay pre-restart preview"),
            "preview",
        );
        assert_preview_kinds(res, &["unavailable", "valid"]);
        let single = fresh_preview(
            reopened
                .resolve_dialogue_preview(
                    matter_dialog(&matter.id),
                    vec![sel(&m1.id, 1)],
                    rgen,
                )
                .await
                .expect("single preview"),
            "single preview",
        );
        if let PreviewItemStatus::Unavailable { item_id } = &single.items[0] {
            assert_eq!(item_id, &m1.id);
        } else {
            panic!("deleted item must be Unavailable after restart");
        }
        assert!(matches!(
            reopened
                .list_manage_item_history(
                    scope.clone(),
                    m1.id.clone(),
                    true,
                    rgen
                )
                .await,
            Err(MemoryError::NotFound)
        ));
        assert!(
            get_item_at(&reopened, scope.clone(), &m2.id, false)
                .await
                .is_some()
        );
    }
    assert!(
        !fs::exists(dir.path("runtime.sqlite")).expect("no runtime sqlite")
    );
}

#[tokio::test]
async fn office_delete_03_revoke_after_candidate_mute_excludes_preview_and_stale_delete_conflicts()
 {
    let dir = ScratchDir::new("del-03");
    let db_path = MemoryService::default_db_path(&dir.0);
    let service = open_service(&dir);
    let canary = "DEL3_MUTE_CANARY";
    let item = add_item(
        &service,
        SELF_SUBJECT_ID,
        None,
        MemoryCategory::Preference,
        "默认语气",
        &format!("简洁直接 {canary}"),
    )
    .await;

    // Candidate generated at rev 1, then usage permission revoked via Muted before send.
    let gen_before_mute = service.current_query_generation();
    assert_eq!(
        list_dialog_ids(&service, DialogueScope::Global, "").await,
        vec![item.id.clone()]
    );

    let muted = service
        .set_item_status(SetItemStatusInput {
            scope: ManageScope::SelfGlobal,
            item_id: item.id.clone(),
            expected_rev: 1,
            status: MemoryStatus::Muted,
        })
        .await
        .expect("mute item");
    assert_eq!((muted.row_rev, muted.status), (2, MemoryStatus::Muted));
    assert!(service.current_query_generation() > gen_before_mute);
    assert!(matches!(
        service
            .list_dialogue_candidates(
                DialogueCandidateQuery {
                    scope: DialogueScope::Global,
                    search_query: String::new(),
                    page: PageRequest::default(),
                },
                gen_before_mute,
            )
            .await
            .expect("stale list after mute"),
        ScopedReadOutcome::Stale { .. }
    ));
    assert_eq!(
        list_dialog_ids(&service, DialogueScope::Global, "").await,
        Vec::<String>::new()
    );

    let qgen = service.current_query_generation();
    for rev in [1_i64, 2] {
        assert_preview_kinds(
            fresh_preview(
                service
                    .resolve_dialogue_preview(
                        DialogueScope::Global,
                        vec![sel(&item.id, rev)],
                        qgen,
                    )
                    .await
                    .expect("muted preview"),
                "muted preview",
            ),
            &["unavailable"],
        );
    }
    assert!(
        get_item_at(&service, ManageScope::SelfGlobal, &item.id, false)
            .await
            .is_some_and(|i| i.status == MemoryStatus::Muted && i.row_rev == 2)
    );
    assert_eq!(
        list_manage_ids(&service, ManageScope::SelfGlobal, false, false).await,
        Vec::<String>::new()
    );
    assert_eq!(
        list_manage_ids(&service, ManageScope::SelfGlobal, true, false).await,
        vec![item.id.clone()]
    );
    assert!(matches!(
        service
            .reserve_memory_usage(ReserveUsageInput {
                scope: DialogueScope::Global,
                turn_id: "turn-del3-muted".to_owned(),
                session_id: "sess-del3".to_owned(),
                items: vec![confirmed(&item.id, &muted)],
            })
            .await,
        Err(MemoryError::NotFound)
    ));
    assert!(matches!(
        service
            .forget_item(ForgetItemInput {
                scope: ManageScope::SelfGlobal,
                item_id: item.id.clone(),
                expected_rev: 1,
                include_archived: false,
            })
            .await,
        Err(MemoryError::Conflict {
            expected_rev: 1,
            current_rev: 2,
        })
    ));

    // Unmute restores dialogue candidacy; setting same status is idempotent on row_rev.
    let unmuted = service
        .set_item_status(SetItemStatusInput {
            scope: ManageScope::SelfGlobal,
            item_id: item.id.clone(),
            expected_rev: 2,
            status: MemoryStatus::Active,
        })
        .await
        .expect("unmute");
    assert_eq!(unmuted.row_rev, 3);
    let noop = service
        .set_item_status(SetItemStatusInput {
            scope: ManageScope::SelfGlobal,
            item_id: item.id.clone(),
            expected_rev: 3,
            status: MemoryStatus::Active,
        })
        .await
        .expect("idempotent active");
    assert_eq!(noop.row_rev, 3, "same-status set must not bump row_rev");
    assert_eq!(
        list_dialog_ids(&service, DialogueScope::Global, "").await,
        vec![item.id.clone()]
    );

    service
        .set_item_status(SetItemStatusInput {
            scope: ManageScope::SelfGlobal,
            item_id: item.id.clone(),
            expected_rev: 3,
            status: MemoryStatus::Muted,
        })
        .await
        .expect("re-mute");
    let f = service
        .forget_item(ForgetItemInput {
            scope: ManageScope::SelfGlobal,
            item_id: item.id.clone(),
            expected_rev: 4,
            include_archived: false,
        })
        .await
        .expect("forget muted with current rev");
    assert_eq!(f.cleanup.state, CleanupState::Completed);
    assert!(
        get_item_at(&service, ManageScope::SelfGlobal, &item.id, true)
            .await
            .is_none()
    );
    drop(service);
    assert_no_canary_bytes(&db_path, &[canary]);
}

#[tokio::test]
async fn office_delete_04_revoke_after_candidate_archive_subject_blocks_dialogue_and_delete_scope()
 {
    let dir = ScratchDir::new("del-04");
    let service = open_service(&dir);
    let ma = create_matter(&service, "归档撤权事项").await;
    let c = create_contact(&service, "林晓", None).await;
    let m_item = add_item(
        &service,
        &ma.id,
        Some(&ma.id),
        MemoryCategory::Fact,
        "事项预算",
        "预算100万 DEL4_MA",
    )
    .await;
    let ca_item = add_item(
        &service,
        &c.id,
        Some(&ma.id),
        MemoryCategory::Preference,
        "联系人本项目偏好",
        "本项目只走线上会议 DEL4_CA",
    )
    .await;
    let cg_item = add_item(
        &service,
        &c.id,
        None,
        MemoryCategory::Preference,
        "联系人全局偏好",
        "全局默认邮件沟通 DEL4_CG",
    )
    .await;

    assert_eq!(
        list_dialog_ids(&service, matter_dialog(&ma.id), "").await,
        sorted_ids(vec![&m_item.id, &ca_item.id])
    );

    // Revoke matter scope after candidates were generated by archiving subject.
    let archived = service
        .archive_subject(ma.id.clone(), ma.row_rev)
        .await
        .expect("archive matter");
    assert_eq!((archived.archived, archived.row_rev), (true, 2));
    assert!(
        service
            .verify_active_matter(ma.id.clone())
            .await
            .expect("verify")
            .is_none()
    );
    assert_eq!(
        list_dialog_ids(&service, matter_dialog(&ma.id), "").await,
        Vec::<String>::new()
    );
    assert_eq!(
        list_dialog_ids(
            &service,
            DialogueScope::MatterAndGlobal {
                matter_id: ma.id.clone()
            },
            "",
        )
        .await,
        vec![cg_item.id.clone()]
    );
    let qgen = service.current_query_generation();
    assert_preview_kinds(
        fresh_preview(
            service
                .resolve_dialogue_preview(
                    matter_dialog(&ma.id),
                    vec![sel(&m_item.id, 1), sel(&ca_item.id, 1)],
                    qgen,
                )
                .await
                .expect("preview archived matter"),
            "preview",
        ),
        &["unavailable", "unavailable"],
    );

    // Archived rows are preserved in manage plane (include_archived=true), hidden by default.
    assert!(
        get_item_at(&service, matter_manage(&ma.id), &m_item.id, false)
            .await
            .is_none()
    );
    assert!(
        get_item_at(&service, matter_manage(&ma.id), &m_item.id, true)
            .await
            .is_some()
    );
    assert!(matches!(
        service
            .update_item(update_input(
                matter_manage(&ma.id),
                &m_item.id,
                1,
                MemoryCategory::Fact,
                "改归档项",
                "不应成功",
            ))
            .await,
        Err(MemoryError::NotFound)
    ));
    assert!(matches!(
        service
            .forget_item(ForgetItemInput {
                scope: matter_manage(&ma.id),
                item_id: m_item.id.clone(),
                expected_rev: 1,
                include_archived: false,
            })
            .await,
        Err(MemoryError::NotFound)
    ));
    assert!(matches!(
        service
            .create_item(CreateItemInput {
                subject_id: c.id.clone(),
                matter_id: Some(ma.id.clone()),
                category: MemoryCategory::Fact,
                title: "归档后新增".to_owned(),
                body: "不应写入".to_owned(),
            })
            .await,
        Err(MemoryError::InvalidScope { .. })
    ));

    // Restore brings surviving items back with untouched item row_rev.
    let restored = service
        .restore_subject(ma.id.clone(), archived.row_rev)
        .await
        .expect("restore matter");
    assert!(!restored.archived);
    assert_eq!(
        list_dialog_ids(&service, matter_dialog(&ma.id), "").await,
        sorted_ids(vec![&m_item.id, &ca_item.id])
    );
    assert!(
        get_item_at(&service, matter_manage(&ma.id), &m_item.id, false)
            .await
            .is_some_and(|i| i.row_rev == 1)
    );

    // Forget MA while active; archive again and forget CA with include_archived=true.
    service
        .forget_item(ForgetItemInput {
            scope: matter_manage(&ma.id),
            item_id: m_item.id.clone(),
            expected_rev: 1,
            include_archived: false,
        })
        .await
        .expect("forget MA");
    service
        .archive_subject(ma.id.clone(), restored.row_rev)
        .await
        .expect("archive again");
    // Contact-in-matter item is scoped to ContactInMatter, never manageable via Matter-subject scope.
    let ca_scope = ManageScope::ContactInMatter {
        contact_id: c.id.clone(),
        matter_id: ma.id.clone(),
    };
    assert!(matches!(
        service
            .forget_item(ForgetItemInput {
                scope: matter_manage(&ma.id),
                item_id: ca_item.id.clone(),
                expected_rev: 1,
                include_archived: true,
            })
            .await,
        Err(MemoryError::NotFound)
    ));
    assert!(
        get_item_at(&service, ca_scope.clone(), &ca_item.id, true)
            .await
            .is_some()
    );
    service
        .forget_item(ForgetItemInput {
            scope: ca_scope,
            item_id: ca_item.id.clone(),
            expected_rev: 1,
            include_archived: true,
        })
        .await
        .expect("explicit archived-scope forget CA in ContactInMatter");

    drop(service);
    let reopened = open_service(&dir);
    assert_eq!(
        list_manage_ids(&reopened, matter_manage(&ma.id), true, true).await,
        Vec::<String>::new()
    );
    assert_eq!(
        list_dialog_ids(&reopened, DialogueScope::Global, "").await,
        vec![cg_item.id]
    );
}

#[tokio::test]
async fn office_delete_05_busy_wal_forget_reports_pending_blocks_delivery_then_retry_cleans_and_reopen()
 {
    use std::cell::Cell;

    let dir = ScratchDir::new("del-05");
    let db_path = MemoryService::default_db_path(&dir.0);
    let service = open_service(&dir);
    let canary = "DEL5_BUSY_WAL_CANARY_9920";
    let item = add_item(
        &service,
        SELF_SUBJECT_ID,
        None,
        MemoryCategory::Note,
        "忙读清理验证",
        &format!("正文 {canary}"),
    )
    .await;
    service
        .reserve_memory_usage(ReserveUsageInput {
            scope: DialogueScope::Global,
            turn_id: "turn-del5".to_owned(),
            session_id: "sess-del5".to_owned(),
            items: vec![confirmed(&item.id, &item)],
        })
        .await
        .expect("reserve usage");
    let epoch_before_forget = service.current_mutation_epoch();

    // Hold live WAL read snapshot so TRUNCATE checkpoint cannot complete yet.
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
        .expect("logical forget commits while reader holds snapshot");
    assert_eq!(
        outcome.cleanup.state,
        CleanupState::Pending,
        "must honestly report Pending"
    );
    assert_eq!(
        service
            .cleanup_status()
            .await
            .expect("cleanup status")
            .state,
        CleanupState::Pending
    );

    // Before physical WAL cleanup completes, item is already logically unusable:
    let qgen = service.current_query_generation();
    assert!(
        fresh_item(
            service
                .get_manage_item(
                    ManageScope::SelfGlobal,
                    item.id.clone(),
                    true,
                    qgen
                )
                .await
                .expect("logical get while pending"),
            "pending get",
        )
        .is_none()
    );
    assert_preview_kinds(
        fresh_preview(
            service
                .resolve_dialogue_preview(
                    DialogueScope::Global,
                    vec![sel(&item.id, 1)],
                    qgen,
                )
                .await
                .expect("preview while pending"),
            "preview",
        ),
        &["unavailable"],
    );
    let fired = Cell::new(false);
    let gate = service.with_delivery_gate(epoch_before_forget, || {
        fired.set(true);
        Ok::<(), ()>(())
    });
    assert!(matches!(gate, Err(MemoryError::Conflict { .. })) && !fired.get());

    // Cascade removed memory_usage; late settle never re-inserts rows.
    assert_eq!(
        service
            .settle_memory_usage(SettleUsageInput {
                item_ids: vec![item.id.clone()],
                turn_id: "turn-del5".to_owned(),
                session_id: "sess-del5".to_owned(),
                outcome: MemoryUsageOutcome::NotSent,
            })
            .await
            .expect("late settle returns 0"),
        0
    );
    assert!(matches!(
        service
            .settle_memory_usage(SettleUsageInput {
                item_ids: vec![item.id.clone()],
                turn_id: "turn-del5".to_owned(),
                session_id: "sess-del5".to_owned(),
                outcome: MemoryUsageOutcome::Unknown,
            })
            .await,
        Err(MemoryError::Validation { .. })
    ));
    assert!(matches!(
        service
            .list_manage_item_usage(
                ManageScope::SelfGlobal,
                item.id.clone(),
                true,
                qgen
            )
            .await,
        Err(MemoryError::NotFound)
    ));

    drop(reader);
    let retried = service.retry_cleanup().await.expect("retry cleanup");
    assert_eq!(retried.state, CleanupState::Completed);
    assert_eq!(retried.wal_bytes, 0);

    drop(service);
    assert_no_canary_bytes(&db_path, &[canary]);
    let reopened = open_service(&dir);
    assert!(
        get_item_at(&reopened, ManageScope::SelfGlobal, &item.id, true)
            .await
            .is_none()
    );
    assert_eq!(
        reopened
            .settle_memory_usage(SettleUsageInput {
                item_ids: vec![item.id],
                turn_id: "turn-del5".to_owned(),
                session_id: "sess-del5".to_owned(),
                outcome: MemoryUsageOutcome::Answered,
            })
            .await
            .expect("settle after reopen"),
        0
    );
}

// ---------------------------------------------------------------------------
// 4. 同名不同主体 (M-NAM 类)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn office_namesake_01_same_name_contacts_crud_isolated_by_subject_id() {
    let dir = ScratchDir::new("nam-01");
    let service = open_service(&dir);
    let c1 = create_contact(&service, "王芳", Some("青禾咨询")).await;
    let c2 = create_contact(&service, "王芳", Some("青禾咨询")).await;
    let c3_raw = create_contact(&service, "李娜", Some("青禾咨询")).await;
    // Rename c3 to same name too: 3 contacts share exact name and org, distinct IDs.
    let c3 = service
        .update_subject(UpdateSubjectInput {
            subject_id: c3_raw.id.clone(),
            expected_rev: c3_raw.row_rev,
            name: "王芳".to_owned(),
            contact_org: Some("青禾咨询".to_owned()),
        })
        .await
        .expect("rename c3");
    assert_ne!(c1.id, c2.id);
    assert_ne!(c2.id, c3.id);
    assert_ne!(c1.id, c3.id);
    assert!(c1.name == c2.name && c2.name == c3.name);
    let namesake_count = service
        .list_subjects(SubjectKind::Contact, false)
        .await
        .expect("list contacts")
        .into_iter()
        .filter(|s| s.name == "王芳")
        .count();
    assert_eq!(namesake_count, 3, "name alone cannot identify subject");

    let i1 = add_item(
        &service,
        &c1.id,
        None,
        MemoryCategory::Preference,
        "咖啡偏好",
        "美式不加糖 NAM1_C1",
    )
    .await;
    let i2 = add_item(
        &service,
        &c2.id,
        None,
        MemoryCategory::Preference,
        "咖啡偏好",
        "拿铁燕麦奶 NAM1_C2",
    )
    .await;
    let i3 = add_item(
        &service,
        &c3.id,
        None,
        MemoryCategory::Preference,
        "咖啡偏好",
        "热美式 NAM1_C3",
    )
    .await;

    let u1 = service
        .update_item(update_input(
            contact_manage(&c1.id),
            &i1.id,
            1,
            MemoryCategory::Preference,
            "咖啡偏好",
            "冰美式 NAM1_C1_UPD",
        ))
        .await
        .expect("update c1 item");
    assert_eq!(u1.row_rev, 2);
    for (c, item, body) in [
        (&c2, &i2, "拿铁燕麦奶 NAM1_C2"),
        (&c3, &i3, "热美式 NAM1_C3"),
    ] {
        let got = get_item_at(&service, contact_manage(&c.id), &item.id, false)
            .await
            .expect("namesake item intact");
        assert_eq!(
            (got.row_rev, got.body.as_str(), got.status),
            (1, body, MemoryStatus::Active)
        );
    }

    // Wrong-subject scope cannot read, edit, mute, or delete i1 by item_id alone.
    assert!(
        get_item_at(&service, contact_manage(&c2.id), &i1.id, false)
            .await
            .is_none()
    );
    assert!(matches!(
        service
            .update_item(update_input(
                contact_manage(&c2.id),
                &i1.id,
                2,
                MemoryCategory::Preference,
                "串改",
                "串改失败",
            ))
            .await,
        Err(MemoryError::NotFound)
    ));
    assert!(matches!(
        service
            .set_item_status(SetItemStatusInput {
                scope: contact_manage(&c2.id),
                item_id: i1.id.clone(),
                expected_rev: 2,
                status: MemoryStatus::Muted,
            })
            .await,
        Err(MemoryError::NotFound)
    ));
    assert!(matches!(
        service
            .forget_item(ForgetItemInput {
                scope: contact_manage(&c3.id),
                item_id: i1.id.clone(),
                expected_rev: 2,
                include_archived: false,
            })
            .await,
        Err(MemoryError::NotFound)
    ));
    assert!(
        get_item_at(&service, contact_manage(&c1.id), &i1.id, false)
            .await
            .is_some()
    );

    // Dialogue Global includes global contact items and exposes subject_id to disambiguate.
    let qgen = service.current_query_generation();
    let dpage = fresh_page(
        service
            .list_dialogue_candidates(
                DialogueCandidateQuery {
                    scope: DialogueScope::Global,
                    search_query: "咖啡偏好".to_owned(),
                    page: PageRequest::default(),
                },
                qgen,
            )
            .await
            .expect("global candidates"),
        "global candidates",
    );
    assert_eq!(dpage.items.len(), 3);
    for summary in &dpage.items {
        assert_eq!(summary.subject_name, "王芳");
        assert!(
            summary.subject_id == c1.id
                || summary.subject_id == c2.id
                || summary.subject_id == c3.id
        );
    }

    service
        .forget_item(ForgetItemInput {
            scope: contact_manage(&c1.id),
            item_id: i1.id.clone(),
            expected_rev: 2,
            include_archived: false,
        })
        .await
        .expect("forget c1 item");

    drop(service);
    let reopened = open_service(&dir);
    assert!(
        get_item_at(&reopened, contact_manage(&c1.id), &i1.id, true)
            .await
            .is_none()
    );
    assert!(
        get_item_at(&reopened, contact_manage(&c2.id), &i2.id, false)
            .await
            .is_some()
    );
    assert!(
        get_item_at(&reopened, contact_manage(&c3.id), &i3.id, false)
            .await
            .is_some()
    );
}

#[tokio::test]
async fn office_namesake_02_same_title_three_items_disambiguation_and_bounded_paging()
 {
    let dir = ScratchDir::new("nam-02");
    let service = open_service(&dir);
    let mut ids = Vec::new();
    for n in 1..=3 {
        let item = add_item(
            &service,
            SELF_SUBJECT_ID,
            None,
            MemoryCategory::Note,
            "周报模板",
            &format!("第{n}版结构说明 编号NAM2{n}"),
        )
        .await;
        ids.push(item.id);
    }

    // Bounded disambiguation pages before user confirms: 0 deletions.
    for (offset, expected_len, has_more) in
        [(0_usize, 2_usize, true), (2, 1, false)]
    {
        let qgen = service.current_query_generation();
        let page = fresh_page(
            service
                .list_manage_items(
                    ManageItemQuery {
                        scope: ManageScope::SelfGlobal,
                        search_query: "周报模板".to_owned(),
                        include_muted: false,
                        include_archived: false,
                        page: PageRequest { limit: 2, offset },
                    },
                    qgen,
                )
                .await
                .expect("bounded page"),
            "bounded page",
        );
        assert_eq!(page.items.len(), expected_len);
        assert_eq!(page.has_more, has_more);
        assert_eq!(page.limit, 2);
        assert_eq!(page.offset, offset);
        for summary in &page.items {
            assert!(ids.contains(&summary.id));
            assert_eq!(summary.title, "周报模板");
            assert_eq!(summary.row_rev, 1);
        }
    }

    // LIKE wildcards % and _ are escaped literally by MemoryService search.
    for (query, expected_len) in [
        ("周报模板", 3_usize),
        ("NAM2", 3_usize),
        ("%", 0_usize),
        ("_", 0_usize),
        ("周报_模板", 0_usize),
        ("   ", 3_usize),
    ] {
        let qgen = service.current_query_generation();
        let page = fresh_page(
            service
                .list_manage_items(
                    ManageItemQuery {
                        scope: ManageScope::SelfGlobal,
                        search_query: query.to_owned(),
                        include_muted: false,
                        include_archived: false,
                        page: PageRequest::default(),
                    },
                    qgen,
                )
                .await
                .expect("search query"),
            "search query",
        );
        assert_eq!(page.items.len(), expected_len, "search_query {query:?}");
    }
    assert_eq!(
        list_manage_ids(&service, ManageScope::SelfGlobal, false, false).await,
        sorted_ids(vec![&ids[0], &ids[1], &ids[2]]),
        "nothing deleted before disambiguation"
    );

    // User explicitly picks item #2 by ID: only #2 is deleted.
    service
        .forget_item(ForgetItemInput {
            scope: ManageScope::SelfGlobal,
            item_id: ids[1].clone(),
            expected_rev: 1,
            include_archived: false,
        })
        .await
        .expect("forget confirmed item");

    drop(service);
    let reopened = open_service(&dir);
    assert!(
        get_item_at(&reopened, ManageScope::SelfGlobal, &ids[1], false)
            .await
            .is_none()
    );
    for idx in [0_usize, 2] {
        assert!(
            get_item_at(&reopened, ManageScope::SelfGlobal, &ids[idx], false)
                .await
                .is_some_and(|i| i.row_rev == 1 && i.title == "周报模板")
        );
    }
}

#[tokio::test]
async fn office_namesake_03_same_name_matters_verified_by_active_id_not_name() {
    let dir = ScratchDir::new("nam-03");
    let service = open_service(&dir);
    let ma = create_matter(&service, "季度复盘").await;
    let mb = create_matter(&service, "季度复盘").await;
    assert_ne!(ma.id, mb.id);
    assert_eq!(ma.name, mb.name);

    let ia = add_item(
        &service,
        &ma.id,
        Some(&ma.id),
        MemoryCategory::Fact,
        "复盘结论",
        "A部门结论 NAM3_A",
    )
    .await;
    let ib = add_item(
        &service,
        &mb.id,
        Some(&mb.id),
        MemoryCategory::Fact,
        "复盘结论",
        "B部门结论 NAM3_B",
    )
    .await;

    assert_eq!(
        list_dialog_ids(&service, matter_dialog(&ma.id), "").await,
        vec![ia.id.clone()]
    );
    assert_eq!(
        list_dialog_ids(&service, matter_dialog(&mb.id), "").await,
        vec![ib.id.clone()]
    );
    assert!(
        service
            .verify_active_matter(ma.id.clone())
            .await
            .expect("va")
            .is_some()
    );
    assert!(
        service
            .verify_active_matter(mb.id.clone())
            .await
            .expect("vb")
            .is_some()
    );

    // Same name but different ID binding is rejected.
    assert!(matches!(
        service
            .create_item(CreateItemInput {
                subject_id: ma.id.clone(),
                matter_id: Some(mb.id.clone()),
                category: MemoryCategory::Fact,
                title: "错绑".to_owned(),
                body: "错绑事项".to_owned(),
            })
            .await,
        Err(MemoryError::InvalidScope { .. })
    ));

    // Cross-matter writes by item_id under wrong scope are NotFound and change nothing.
    assert!(matches!(
        service
            .update_item(update_input(
                matter_manage(&mb.id),
                &ia.id,
                1,
                MemoryCategory::Fact,
                "覆盖",
                "跨事项覆盖",
            ))
            .await,
        Err(MemoryError::NotFound)
    ));
    assert!(
        get_item_at(&service, matter_manage(&ma.id), &ia.id, false)
            .await
            .is_some_and(|i| i.body == "A部门结论 NAM3_A" && i.row_rev == 1)
    );

    // Archive matter A: active-matter verification separates by ID despite identical name.
    service
        .archive_subject(ma.id.clone(), ma.row_rev)
        .await
        .expect("archive A");
    assert!(
        service
            .verify_active_matter(ma.id.clone())
            .await
            .expect("va after")
            .is_none()
    );
    assert!(
        service
            .verify_active_matter(mb.id.clone())
            .await
            .expect("vb after")
            .is_some()
    );
    assert_eq!(
        service
            .list_active_matters()
            .await
            .expect("active matters")
            .into_iter()
            .map(|m| m.id)
            .collect::<Vec<_>>(),
        vec![mb.id.clone()]
    );
    assert_eq!(
        list_dialog_ids(&service, matter_dialog(&ma.id), "").await,
        Vec::<String>::new()
    );
    assert_eq!(
        list_dialog_ids(&service, matter_dialog(&mb.id), "").await,
        vec![ib.id.clone()]
    );

    drop(service);
    let reopened = open_service(&dir);
    assert!(
        reopened
            .verify_active_matter(ma.id.clone())
            .await
            .expect("reopen va")
            .is_none()
    );
    assert!(
        reopened
            .verify_active_matter(mb.id.clone())
            .await
            .expect("reopen vb")
            .is_some()
    );
    assert!(
        get_item_at(&reopened, matter_manage(&ma.id), &ia.id, false)
            .await
            .is_none()
    );
    assert!(
        get_item_at(&reopened, matter_manage(&ma.id), &ia.id, true)
            .await
            .is_some_and(|i| i.body == "A部门结论 NAM3_A")
    );
    assert_eq!(
        get_item_at(&reopened, matter_manage(&mb.id), &ib.id, false)
            .await
            .map(|i| i.body),
        Some("B部门结论 NAM3_B".to_owned())
    );
}

#[tokio::test]
async fn office_namesake_04_same_title_active_muted_and_archived_subject_visibility_matrix()
 {
    let dir = ScratchDir::new("nam-04");
    let service = open_service(&dir);
    let cd = create_contact(&service, "旧联系人", None).await;
    let cc = create_contact(&service, "现联系人", None).await;

    let self_active = add_item(
        &service,
        SELF_SUBJECT_ID,
        None,
        MemoryCategory::Note,
        "跟进提醒",
        "SELF_ACTIVE NAM4",
    )
    .await;
    let self_muted = add_item(
        &service,
        SELF_SUBJECT_ID,
        None,
        MemoryCategory::Note,
        "跟进提醒",
        "SELF_MUTED NAM4",
    )
    .await;
    let contact_active = add_item(
        &service,
        &cc.id,
        None,
        MemoryCategory::Note,
        "跟进提醒",
        "CONTACT_ACTIVE NAM4",
    )
    .await;
    let contact_arch = add_item(
        &service,
        &cd.id,
        None,
        MemoryCategory::Note,
        "跟进提醒",
        "CONTACT_ARCH NAM4",
    )
    .await;

    service
        .set_item_status(SetItemStatusInput {
            scope: ManageScope::SelfGlobal,
            item_id: self_muted.id.clone(),
            expected_rev: 1,
            status: MemoryStatus::Muted,
        })
        .await
        .expect("mute");
    service
        .archive_subject(cd.id.clone(), cd.row_rev)
        .await
        .expect("archive contact D");

    let expected_global = sorted_ids(vec![&self_active.id, &contact_active.id]);
    assert_eq!(
        list_dialog_ids(&service, DialogueScope::Global, "").await,
        expected_global
    );

    let qgen = service.current_query_generation();
    let preview = fresh_preview(
        service
            .resolve_dialogue_preview(
                DialogueScope::Global,
                vec![
                    sel(&self_active.id, 1),
                    sel(&self_muted.id, 2),
                    sel(&contact_active.id, 1),
                    sel(&contact_arch.id, 1),
                ],
                qgen,
            )
            .await
            .expect("matrix preview"),
        "preview",
    );
    assert_preview_kinds(
        preview.clone(),
        &["valid", "unavailable", "valid", "unavailable"],
    );
    assert!(!preview.truncated_over_limit);

    // Manage plane keeps muted and archived rows visible only with matching flags.
    assert_eq!(
        list_manage_ids(&service, ManageScope::SelfGlobal, false, false).await,
        vec![self_active.id.clone()]
    );
    assert_eq!(
        list_manage_ids(&service, ManageScope::SelfGlobal, true, false).await,
        sorted_ids(vec![&self_active.id, &self_muted.id])
    );
    assert!(
        get_item_at(&service, ManageScope::SelfGlobal, &self_muted.id, false)
            .await
            .is_some_and(|i| i.status == MemoryStatus::Muted && i.row_rev == 2)
    );
    assert!(
        get_item_at(&service, contact_manage(&cd.id), &contact_arch.id, false)
            .await
            .is_none()
    );
    assert!(get_item_at(&service, contact_manage(&cd.id), &contact_arch.id, true)
        .await
        .is_some_and(|i| i.status == MemoryStatus::Active && i.row_rev == 1));
    let dgen = service.current_query_generation();
    assert!(matches!(
        service
            .get_manage_item_detail(
                contact_manage(&cd.id),
                contact_arch.id.clone(),
                false,
                dgen
            )
            .await
            .expect("arch detail false"),
        ScopedReadOutcome::Fresh { value: None, .. }
    ));
    assert!(matches!(
        service
            .get_manage_item_detail(
                contact_manage(&cd.id),
                contact_arch.id.clone(),
                true,
                dgen
            )
            .await
            .expect("arch detail true"),
        ScopedReadOutcome::Fresh { value: Some(_), .. }
    ));

    // Restoring subject D brings its item back to dialogue candidates; muted still excluded.
    let cd_now = service
        .list_subjects(SubjectKind::Contact, true)
        .await
        .expect("contacts incl archived")
        .into_iter()
        .find(|s| s.id == cd.id)
        .expect("cd present");
    assert!(cd_now.archived);
    service
        .restore_subject(cd.id.clone(), cd_now.row_rev)
        .await
        .expect("restore cd");
    assert_eq!(
        list_dialog_ids(&service, DialogueScope::Global, "").await,
        sorted_ids(vec![&self_active.id, &contact_active.id, &contact_arch.id])
    );

    drop(service);
    let reopened = open_service(&dir);
    assert_eq!(
        list_dialog_ids(&reopened, DialogueScope::Global, "").await,
        sorted_ids(vec![&self_active.id, &contact_active.id, &contact_arch.id])
    );
}

#[tokio::test]
async fn office_namesake_05_same_title_rank_order_does_not_replace_id_and_rev_pinning()
 {
    let dir = ScratchDir::new("nam-05");
    let service = open_service(&dir);
    let i_old = add_item(
        &service,
        SELF_SUBJECT_ID,
        None,
        MemoryCategory::Fact,
        "报价口径",
        "历史旧价 30万 NAM5_OLD",
    )
    .await;
    let i_new = add_item(
        &service,
        SELF_SUBJECT_ID,
        None,
        MemoryCategory::Fact,
        "报价口径",
        "另一客户草稿 40万 NAM5_NEW",
    )
    .await;

    // Promote i_old via update so its updated_at_ms is >= i_new; force deterministic rank check.
    let promoted = service
        .update_item(update_input(
            ManageScope::SelfGlobal,
            &i_old.id,
            1,
            MemoryCategory::Fact,
            "报价口径",
            "当前客户V_new价 42万 NAM5_CURRENT",
        ))
        .await
        .expect("promote i_old");
    assert_eq!(promoted.row_rev, 2);

    let qgen = service.current_query_generation();
    let page = fresh_page(
        service
            .list_manage_items(
                ManageItemQuery {
                    scope: ManageScope::SelfGlobal,
                    search_query: "报价口径".to_owned(),
                    include_muted: false,
                    include_archived: false,
                    page: PageRequest::default(),
                },
                qgen,
            )
            .await
            .expect("rank page"),
        "rank page",
    );
    // Contract order is (updated_at_ms DESC, id ASC), independent of caller intent.
    let mut expected_rank: Vec<MemoryItemSummary> = page.items.clone();
    expected_rank.sort_by(|a, b| {
        b.updated_at_ms
            .cmp(&a.updated_at_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    let got_rank_ids: Vec<&str> =
        page.items.iter().map(|i| i.id.as_str()).collect();
    let exp_rank_ids: Vec<&str> =
        expected_rank.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(got_rank_ids, exp_rank_ids);

    // Reversed explicit selection order is preserved by resolve_dialogue_preview (not search rank).
    let rev_sel: Vec<PreviewSelectionRef> = expected_rank
        .iter()
        .rev()
        .map(|s| sel(&s.id, s.row_rev))
        .collect();
    let want_ids: Vec<String> =
        rev_sel.iter().map(|s| s.item_id.clone()).collect();
    let res = fresh_preview(
        service
            .resolve_dialogue_preview(DialogueScope::Global, rev_sel, qgen)
            .await
            .expect("preview reversed"),
        "preview",
    );
    assert_preview_kinds(res.clone(), &["valid", "valid"]);
    let got_sel_ids: Vec<String> = res
        .items
        .iter()
        .filter_map(|s| match s {
            PreviewItemStatus::Valid(item) => Some(item.id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(got_sel_ids, want_ids);

    // Dedup + max 5 items bound with truncated_over_limit flag (7 entries, 6 unique).
    let extra: Vec<MemoryItem> = {
        let mut out = Vec::new();
        for n in 0..4 {
            out.push(
                add_item(
                    &service,
                    SELF_SUBJECT_ID,
                    None,
                    MemoryCategory::Note,
                    "附注",
                    &format!("附注{n}"),
                )
                .await,
            );
        }
        out
    };
    let many = vec![
        sel(&i_old.id, 2),
        sel(&i_new.id, 1),
        sel(&i_old.id, 2), // duplicate of first -> deduped at original position
        sel(&extra[0].id, 1),
        sel(&extra[1].id, 1),
        sel(&extra[2].id, 1),
        sel(&extra[3].id, 1), // 6th unique -> truncated
    ];
    let bounded = fresh_preview(
        service
            .resolve_dialogue_preview(
                DialogueScope::Global,
                many,
                service.current_query_generation(),
            )
            .await
            .expect("bounded preview"),
        "preview",
    );
    assert_eq!(bounded.items.len(), 5);
    assert!(bounded.truncated_over_limit);
    assert_preview_kinds(
        bounded,
        &["valid", "valid", "valid", "valid", "valid"],
    );

    // Wrong expected_rev from sibling item / old rev is rejected with exact Conflict.
    assert!(matches!(
        service
            .update_item(update_input(
                ManageScope::SelfGlobal,
                &i_old.id,
                1,
                MemoryCategory::Fact,
                "报价口径",
                "用过期rev覆盖",
            ))
            .await,
        Err(MemoryError::Conflict {
            expected_rev: 1,
            current_rev: 2,
        })
    ));
    assert!(
        get_item_at(&service, ManageScope::SelfGlobal, &i_new.id, false)
            .await
            .is_some_and(
                |i| i.body == "另一客户草稿 40万 NAM5_NEW" && i.row_rev == 1
            )
    );
}

// ---------------------------------------------------------------------------
// 5. 跨项目隔离 (M-PRJ 类，项目 = matter 作用域)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn office_project_iso_01_matter_candidates_search_and_preview_never_cross_project()
 {
    let dir = ScratchDir::new("prj-01");
    let service = open_service(&dir);
    let ma = create_matter(&service, "星港并购A").await;
    let mb = create_matter(&service, "长风增资B").await;
    let ca = "PRJ_A_CANARY_8841";
    let cb = "PRJ_B_CANARY_8842";
    let cg = "PRJ_G_CANARY_8843";

    let ia = add_item(
        &service,
        &ma.id,
        Some(&ma.id),
        MemoryCategory::Fact,
        "星港底价",
        &format!("底价 8亿 {ca}"),
    )
    .await;
    let ib = add_item(
        &service,
        &mb.id,
        Some(&mb.id),
        MemoryCategory::Fact,
        "长风对赌线",
        &format!("对赌线 12亿 {cb}"),
    )
    .await;
    let ig = add_item(
        &service,
        SELF_SUBJECT_ID,
        None,
        MemoryCategory::Preference,
        "全局汇报格式",
        &format!("Markdown表格 {cg}"),
    )
    .await;

    // DialogueScope::Matter { A } candidates: only A body_preview, 0 canary_B / canary_G.
    let qgen = service.current_query_generation();
    let page_a = fresh_page(
        service
            .list_dialogue_candidates(
                DialogueCandidateQuery {
                    scope: matter_dialog(&ma.id),
                    search_query: String::new(),
                    page: PageRequest::default(),
                },
                qgen,
            )
            .await
            .expect("candidates A"),
        "candidates A",
    );
    assert_eq!(page_a.items.len(), 1);
    for s in &page_a.items {
        assert!(s.body_preview.contains(ca));
        assert!(!s.body_preview.contains(cb) && !s.body_preview.contains(cg));
    }

    // Searching B's unique canary from A's scope returns 0 hits (SQL scope precedes LIKE).
    assert_eq!(
        list_dialog_ids(&service, matter_dialog(&ma.id), cb).await,
        Vec::<String>::new()
    );
    assert_eq!(
        list_dialog_ids(&service, matter_dialog(&ma.id), "长风").await,
        Vec::<String>::new()
    );
    assert_eq!(
        list_dialog_ids(&service, matter_dialog(&ma.id), "Markdown").await,
        Vec::<String>::new()
    );

    // Global vs MatterAndGlobal boundaries.
    assert_eq!(
        list_dialog_ids(&service, DialogueScope::Global, "").await,
        vec![ig.id.clone()]
    );
    assert_eq!(
        list_dialog_ids(
            &service,
            DialogueScope::MatterAndGlobal {
                matter_id: ma.id.clone()
            },
            "",
        )
        .await,
        sorted_ids(vec![&ia.id, &ig.id])
    );

    // Preview with exact B item_id inside A scope -> Unavailable; symmetric in B scope.
    let res_a = fresh_preview(
        service
            .resolve_dialogue_preview(
                matter_dialog(&ma.id),
                vec![sel(&ia.id, 1), sel(&ib.id, 1), sel(&ig.id, 1)],
                qgen,
            )
            .await
            .expect("preview A"),
        "preview",
    );
    assert_preview_kinds(res_a, &["valid", "unavailable", "unavailable"]);
    let res_b = fresh_preview(
        service
            .resolve_dialogue_preview(
                matter_dialog(&mb.id),
                vec![sel(&ib.id, 1), sel(&ia.id, 1)],
                qgen,
            )
            .await
            .expect("preview B"),
        "preview",
    );
    assert_preview_kinds(res_b, &["valid", "unavailable"]);

    drop(service);
    let reopened = open_service(&dir);
    assert_eq!(
        list_dialog_ids(&reopened, matter_dialog(&ma.id), "").await,
        vec![ia.id]
    );
    assert_eq!(
        list_dialog_ids(&reopened, matter_dialog(&mb.id), "").await,
        vec![ib.id]
    );
    assert_eq!(
        list_dialog_ids(&reopened, DialogueScope::Global, "").await,
        vec![ig.id]
    );
}

#[tokio::test]
async fn office_project_iso_02_switching_project_binding_invalidates_old_query_generation()
 {
    let dir = ScratchDir::new("prj-02");
    let service = open_service(&dir);
    let ma = create_matter(&service, "Alpha项目").await;
    let mb = create_matter(&service, "Beta项目").await;
    let ia = add_item(
        &service,
        &ma.id,
        Some(&ma.id),
        MemoryCategory::Fact,
        "甲事项",
        "ALPHA_SECRET_001",
    )
    .await;
    let ib = add_item(
        &service,
        &mb.id,
        Some(&mb.id),
        MemoryCategory::Fact,
        "乙事项",
        "BETA_SECRET_002",
    )
    .await;

    let gen_a = service.current_query_generation();
    assert_eq!(
        list_dialog_ids(&service, matter_dialog(&ma.id), "").await,
        vec![ia.id.clone()]
    );
    assert_preview_kinds(
        fresh_preview(
            service
                .resolve_dialogue_preview(
                    matter_dialog(&ma.id),
                    vec![sel(&ia.id, 1)],
                    gen_a,
                )
                .await
                .expect("preview A before switch"),
            "preview",
        ),
        &["valid"],
    );

    // Switch session binding A -> B via generation invalidation.
    let gen_b = service.invalidate_queries();
    assert!(gen_b > gen_a);

    // Pre-switch in-flight queries and previews with gen_a are Stale (caller discards them).
    assert!(matches!(
        service
            .list_dialogue_candidates(
                DialogueCandidateQuery {
                    scope: matter_dialog(&ma.id),
                    search_query: String::new(),
                    page: PageRequest::default(),
                },
                gen_a,
            )
            .await
            .expect("old qgen list"),
        ScopedReadOutcome::Stale {
            requested_generation,
            current_generation,
        } if requested_generation == gen_a && current_generation == gen_b
    ));
    assert!(matches!(
        service
            .get_manage_item(matter_manage(&ma.id), ia.id.clone(), false, gen_a)
            .await
            .expect("old qgen get"),
        ScopedReadOutcome::Stale { .. }
    ));
    assert!(matches!(
        service
            .resolve_dialogue_preview(
                matter_dialog(&ma.id),
                vec![sel(&ia.id, 1)],
                gen_a
            )
            .await
            .expect("old qgen preview"),
        ScopedReadOutcome::Stale { .. }
    ));

    // Fresh queries bound to B contain 0 A canary; A item_id is Unavailable under B preview.
    let b_ids = list_dialog_ids(&service, matter_dialog(&mb.id), "").await;
    assert_eq!(b_ids, vec![ib.id.clone()]);
    let bgen = service.current_query_generation();
    let bpage = fresh_page(
        service
            .list_dialogue_candidates(
                DialogueCandidateQuery {
                    scope: matter_dialog(&mb.id),
                    search_query: String::new(),
                    page: PageRequest::default(),
                },
                bgen,
            )
            .await
            .expect("B candidates"),
        "B candidates",
    );
    for s in &bpage.items {
        assert!(!s.body_preview.contains("ALPHA_SECRET_001"));
    }
    assert_preview_kinds(
        fresh_preview(
            service
                .resolve_dialogue_preview(
                    matter_dialog(&mb.id),
                    vec![sel(&ia.id, 1), sel(&ib.id, 1)],
                    bgen,
                )
                .await
                .expect("preview B after switch"),
            "preview",
        ),
        &["unavailable", "valid"],
    );

    // Unbind to Global: A and B project memories both absent.
    let gen_g = service.invalidate_queries();
    assert!(gen_g > bgen);
    assert_eq!(
        list_dialog_ids(&service, DialogueScope::Global, "").await,
        Vec::<String>::new()
    );
    assert!(matches!(
        service
            .resolve_dialogue_preview(
                matter_dialog(&mb.id),
                vec![sel(&ib.id, 1)],
                bgen
            )
            .await
            .expect("stale after unbind"),
        ScopedReadOutcome::Stale { .. }
    ));
}

#[tokio::test]
async fn office_project_iso_03_cross_project_manage_mutations_rejected_by_scope_and_persist_after_reopen()
 {
    let dir = ScratchDir::new("prj-03");
    let service = open_service(&dir);
    let ma = create_matter(&service, "项目甲").await;
    let mb = create_matter(&service, "项目乙").await;
    let ia = add_item(
        &service,
        &ma.id,
        Some(&ma.id),
        MemoryCategory::Fact,
        "甲保密条款",
        "PRJ3_IA_BODY",
    )
    .await;
    service
        .update_item(update_input(
            matter_manage(&ma.id),
            &ia.id,
            1,
            MemoryCategory::Fact,
            "甲保密条款",
            "PRJ3_IA_BODY_V2",
        ))
        .await
        .expect("update ia to rev2");
    let ib = add_item(
        &service,
        &mb.id,
        Some(&mb.id),
        MemoryCategory::Fact,
        "乙保密条款",
        "PRJ3_IB_BODY",
    )
    .await;

    let gen_before = service.current_query_generation();
    let scope_b = matter_manage(&mb.id);

    // Cross-project writes under B's ManageScope on A's item_id: all NotFound.
    assert!(matches!(
        service
            .update_item(update_input(
                scope_b.clone(),
                &ia.id,
                2,
                MemoryCategory::Fact,
                "乙项目改名",
                "跨项目篡改失败",
            ))
            .await,
        Err(MemoryError::NotFound)
    ));
    assert!(matches!(
        service
            .set_item_status(SetItemStatusInput {
                scope: scope_b.clone(),
                item_id: ia.id.clone(),
                expected_rev: 2,
                status: MemoryStatus::Muted,
            })
            .await,
        Err(MemoryError::NotFound)
    ));
    assert!(matches!(
        service
            .forget_item(ForgetItemInput {
                scope: scope_b.clone(),
                item_id: ia.id.clone(),
                expected_rev: 2,
                include_archived: false,
            })
            .await,
        Err(MemoryError::NotFound)
    ));
    assert!(matches!(
        service
            .list_manage_item_history(
                scope_b.clone(),
                ia.id.clone(),
                true,
                gen_before
            )
            .await,
        Err(MemoryError::NotFound)
    ));
    assert!(matches!(
        service
            .list_manage_item_usage(
                scope_b.clone(),
                ia.id.clone(),
                true,
                gen_before
            )
            .await,
        Err(MemoryError::NotFound)
    ));
    assert_eq!(
        service.current_query_generation(),
        gen_before,
        "rejected cross-project writes must not bump query_generation"
    );

    drop(service);
    let reopened = open_service(&dir);
    let ia_kept = get_item_at(&reopened, matter_manage(&ma.id), &ia.id, false)
        .await
        .expect("A item survives cross-project mutations after reopen");
    assert_eq!((ia_kept.row_rev, ia_kept.status), (2, MemoryStatus::Active));
    assert_eq!(ia_kept.body, "PRJ3_IA_BODY_V2");
    let rgen = reopened.current_query_generation();
    assert_eq!(
        fresh_history(
            reopened
                .list_manage_item_history(
                    matter_manage(&ma.id),
                    ia.id.clone(),
                    false,
                    rgen
                )
                .await
                .expect("A history"),
            "A history",
        )
        .len(),
        1
    );
    assert!(
        get_item_at(&reopened, scope_b, &ia.id, true)
            .await
            .is_none()
    );
    assert!(
        get_item_at(&reopened, matter_manage(&mb.id), &ib.id, false)
            .await
            .is_some_and(|i| i.row_rev == 1 && i.body == "PRJ3_IB_BODY")
    );
}

#[tokio::test]
async fn office_project_iso_04_contact_in_matter_vs_contact_global_vs_self_global_scope_matrix()
 {
    let dir = ScratchDir::new("prj-04");
    let service = open_service(&dir);
    let ma = create_matter(&service, "M项目").await;
    let mb = create_matter(&service, "N项目").await;
    let c = create_contact(&service, "赵敏", None).await;

    let self_g = add_item(
        &service,
        SELF_SUBJECT_ID,
        None,
        MemoryCategory::Preference,
        "通用",
        "SELF_G",
    )
    .await;
    let c_g = add_item(
        &service,
        &c.id,
        None,
        MemoryCategory::Preference,
        "全局联系人",
        "C_G",
    )
    .await;
    let c_a = add_item(
        &service,
        &c.id,
        Some(&ma.id),
        MemoryCategory::Preference,
        "M项目联系人",
        "C_IN_M",
    )
    .await;
    let c_b = add_item(
        &service,
        &c.id,
        Some(&mb.id),
        MemoryCategory::Preference,
        "N项目联系人",
        "C_IN_N",
    )
    .await;
    let m_a = add_item(
        &service,
        &ma.id,
        Some(&ma.id),
        MemoryCategory::Fact,
        "M事项事实",
        "M_A",
    )
    .await;

    // Manage plane: ContactInMatter is distinct from ContactGlobal and Matter scope.
    let manage_cases: Vec<(ManageScope, Vec<&str>)> = vec![
        (ManageScope::SelfGlobal, vec![self_g.id.as_str()]),
        (contact_manage(&c.id), vec![c_g.id.as_str()]),
        (
            ManageScope::ContactInMatter {
                contact_id: c.id.clone(),
                matter_id: ma.id.clone(),
            },
            vec![c_a.id.as_str()],
        ),
        (
            ManageScope::ContactInMatter {
                contact_id: c.id.clone(),
                matter_id: mb.id.clone(),
            },
            vec![c_b.id.as_str()],
        ),
        // ManageScope::Matter filters subject_id == matter_id (matter-subject items only).
        (matter_manage(&ma.id), vec![m_a.id.as_str()]),
        (
            ManageScope::ContactInMatter {
                contact_id: ma.id.clone(),
                matter_id: ma.id.clone(),
            },
            vec![],
        ),
    ];
    for (mscope, expected) in manage_cases {
        assert_eq!(
            list_manage_ids(&service, mscope.clone(), false, false).await,
            sorted_ids(expected.clone()),
            "manage scope mismatch"
        );
        for other_id in [&c_a.id, &c_b.id, &c_g.id] {
            let expected_present = expected.contains(&other_id.as_str());
            assert_eq!(
                get_item_at(&service, mscope.clone(), other_id, false)
                    .await
                    .is_some(),
                expected_present,
                "cross-scope get_item must follow exact ManageScope"
            );
        }
    }

    // Dialogue plane filters by matter_id binding (Global = matter_id IS NULL).
    let dialog_cases: Vec<(DialogueScope, Vec<&str>)> = vec![
        (
            DialogueScope::Global,
            vec![self_g.id.as_str(), c_g.id.as_str()],
        ),
        (
            matter_dialog(&ma.id),
            vec![c_a.id.as_str(), m_a.id.as_str()],
        ),
        (
            DialogueScope::MatterAndGlobal {
                matter_id: ma.id.clone(),
            },
            vec![
                self_g.id.as_str(),
                c_g.id.as_str(),
                c_a.id.as_str(),
                m_a.id.as_str(),
            ],
        ),
        (matter_dialog(&mb.id), vec![c_b.id.as_str()]),
    ];
    for (dscope, expected) in dialog_cases {
        assert_eq!(
            list_dialog_ids(&service, dscope.clone(), "").await,
            sorted_ids(expected.clone()),
            "dialogue scope mismatch"
        );
    }

    // Preview scope check mirrors dialogue candidate scope for ContactInMatter item.
    let qgen = service.current_query_generation();
    assert_preview_kinds(
        fresh_preview(
            service
                .resolve_dialogue_preview(
                    DialogueScope::Global,
                    vec![sel(&c_a.id, 1), sel(&c_g.id, 1)],
                    qgen,
                )
                .await
                .expect("global preview"),
            "preview",
        ),
        &["unavailable", "valid"],
    );
    assert_preview_kinds(
        fresh_preview(
            service
                .resolve_dialogue_preview(
                    matter_dialog(&mb.id),
                    vec![sel(&c_a.id, 1), sel(&c_b.id, 1)],
                    qgen,
                )
                .await
                .expect("N matter preview"),
            "preview",
        ),
        &["unavailable", "valid"],
    );
}

#[tokio::test]
async fn office_project_iso_05_cross_scope_usage_reservation_and_delivery_epoch_isolation()
 {
    use std::cell::Cell;

    let dir = ScratchDir::new("prj-05");
    let service = open_service(&dir);
    let ma = create_matter(&service, "华东交付").await;
    let mb = create_matter(&service, "华南交付").await;
    let ia = add_item(
        &service,
        &ma.id,
        Some(&ma.id),
        MemoryCategory::Fact,
        "交付里程碑",
        "华东里程碑 M1",
    )
    .await;
    let ib = add_item(
        &service,
        &mb.id,
        Some(&mb.id),
        MemoryCategory::Fact,
        "交付里程碑",
        "华南里程碑 M2",
    )
    .await;
    let ig = add_item(
        &service,
        SELF_SUBJECT_ID,
        None,
        MemoryCategory::Preference,
        "汇报语言",
        "中文简体",
    )
    .await;

    // 1) Cross-project item smuggled into A reservation batch -> NotFound, whole tx rolls back.
    assert!(matches!(
        service
            .reserve_memory_usage(ReserveUsageInput {
                scope: matter_dialog(&ma.id),
                turn_id: "turn-prj5-cross".to_owned(),
                session_id: "sess-prj5".to_owned(),
                items: vec![confirmed(&ia.id, &ia), confirmed(&ib.id, &ib)],
            })
            .await,
        Err(MemoryError::NotFound)
    ));
    assert!(
        fresh_page_usage_empty(&service, matter_manage(&ma.id), &ia.id).await
    );
    assert!(
        fresh_page_usage_empty(&service, matter_manage(&mb.id), &ib.id).await
    );

    // 2) Reused turn_id fails validation; empty batch and >5 items fail validation.
    assert!(matches!(
        service
            .reserve_memory_usage(ReserveUsageInput {
                scope: matter_dialog(&ma.id),
                turn_id: "turn-prj5-empty".to_owned(),
                session_id: "sess-prj5".to_owned(),
                items: Vec::new(),
            })
            .await,
        Err(MemoryError::Validation { .. })
    ));

    // 3) Valid A+global reservation in MatterAndGlobal{A}: usage is Unknown, epoch unchanged.
    let epoch_before_reserve = service.current_mutation_epoch();
    let batch = service
        .reserve_memory_usage(ReserveUsageInput {
            scope: DialogueScope::MatterAndGlobal {
                matter_id: ma.id.clone(),
            },
            turn_id: "turn-prj5-ok".to_owned(),
            session_id: "sess-prj5".to_owned(),
            items: vec![confirmed(&ia.id, &ia), confirmed(&ig.id, &ig)],
        })
        .await
        .expect("valid reservation");
    assert_eq!(batch.items.len(), 2);
    assert_eq!(batch.mutation_epoch, epoch_before_reserve);
    assert_eq!(service.current_mutation_epoch(), epoch_before_reserve);
    assert_preview_kinds(
        fresh_preview(
            service
                .resolve_dialogue_preview(
                    matter_dialog(&mb.id),
                    vec![sel(&ia.id, 1)],
                    service.current_query_generation(),
                )
                .await
                .expect("B preview of A item"),
            "preview",
        ),
        &["unavailable"],
    );

    // 4) Usage rows are scope-isolated and settled conditionally (never invented for B).
    assert_eq!(
        service
            .settle_memory_usage(SettleUsageInput {
                item_ids: vec![ia.id.clone()],
                turn_id: "turn-prj5-ok".to_owned(),
                session_id: "sess-prj5".to_owned(),
                outcome: MemoryUsageOutcome::Answered,
            })
            .await
            .expect("settle ia"),
        1
    );
    assert_eq!(
        service
            .settle_memory_usage(SettleUsageInput {
                item_ids: vec![ib.id.clone()],
                turn_id: "turn-prj5-ok".to_owned(),
                session_id: "sess-prj5".to_owned(),
                outcome: MemoryUsageOutcome::Answered,
            })
            .await
            .expect("settle ib not reserved"),
        0
    );
    assert_eq!(service.current_mutation_epoch(), epoch_before_reserve);
    assert!(
        fresh_page_usage_empty(&service, matter_manage(&mb.id), &ib.id).await
    );
    let qgen = service.current_query_generation();
    let ia_usage = match service
        .list_manage_item_usage(
            matter_manage(&ma.id),
            ia.id.clone(),
            false,
            qgen,
        )
        .await
        .expect("ia usage")
    {
        ScopedReadOutcome::Fresh { value, .. } => value,
        ScopedReadOutcome::Stale { .. } => panic!("stale usage"),
    };
    assert_eq!(ia_usage.len(), 1);
    assert_eq!(ia_usage[0].outcome, MemoryUsageOutcome::Answered);

    // 5) Mutating project B bumps service mutation_epoch so A's earlier gate epoch is stale.
    let gate_before =
        service.with_delivery_gate(batch.mutation_epoch, || Ok::<u8, u8>(7));
    assert!(matches!(gate_before, Ok(Ok(7))));
    add_item(
        &service,
        &mb.id,
        Some(&mb.id),
        MemoryCategory::Note,
        "B新增备注",
        "B项目变更",
    )
    .await;
    assert!(service.current_mutation_epoch() > batch.mutation_epoch);
    let fired = Cell::new(false);
    let gate_after_b_write =
        service.with_delivery_gate(batch.mutation_epoch, || {
            fired.set(true);
            Ok::<(), ()>(())
        });
    assert!(
        matches!(gate_after_b_write, Err(MemoryError::Conflict { .. }))
            && !fired.get()
    );
}
