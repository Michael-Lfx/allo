//! Local offline office-memory regression tests on the real [`MemoryService`].
//!
//! Covers 5 categories x 5 distinct business scenarios (explicit self save,
//! correction incl. concurrent stale rev, deletion incl. restart and revoke
//! after candidate, same-name different subjects, cross-project isolation).
//! Host provenance / external-material poisoning is verified at the entry by a
//! separate work item; nothing here mocks permission checks inside the service.

use std::cell::Cell;
use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_core::fs;
use flowy_memory::{
    CleanupState, ConfirmedMemoryRef, CreateItemInput, CreateSubjectInput,
    DialogueCandidateQuery, DialoguePreviewResolution, DialogueScope,
    ForgetItemInput, ForgetOutcome, MAX_ITEM_BODY_CHARS, MAX_ITEM_TITLE_CHARS,
    ManageItemDetail, ManageItemQuery, ManageScope, MemoryCategory,
    MemoryError, MemoryHistoryEntry, MemoryItem, MemoryItemPage,
    MemoryItemSummary, MemoryService, MemoryStatus, MemorySubject,
    MemoryUsageOutcome, MemoryUsageRecord, PageRequest, PreviewItemStatus,
    PreviewSelectionRef, ReserveUsageInput, ReservedUsageBatch,
    SELF_SUBJECT_ID, ScopedReadOutcome, SetItemStatusInput, SettleUsageInput,
    SubjectKind, UpdateItemInput, UpdateSubjectInput,
};
use rusqlite::{Connection, params};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const SELF_SCOPE: ManageScope = ManageScope::SelfGlobal;
const GLOBAL_DIALOG: DialogueScope = DialogueScope::Global;
const FACT: MemoryCategory = MemoryCategory::Fact;
const PREF: MemoryCategory = MemoryCategory::Preference;
const NOTE: MemoryCategory = MemoryCategory::Note;
const REDLINE: MemoryCategory = MemoryCategory::Redline;
const ACTIVE: MemoryStatus = MemoryStatus::Active;
const MUTED: MemoryStatus = MemoryStatus::Muted;

fn test_err(message: String) -> Box<dyn Error> {
    Box::new(std::io::Error::other(message))
}

fn into_fresh<T>(outcome: ScopedReadOutcome<T>, label: &str) -> TestResult<T> {
    let ScopedReadOutcome::Fresh { value, .. } = outcome else {
        return Err(test_err(format!("{label}: unexpected stale read")));
    };
    Ok(value)
}

fn required<T>(value: Option<T>, label: &str) -> TestResult<T> {
    let Some(item) = value else {
        return Err(test_err(format!("{label}: expected present value")));
    };
    Ok(item)
}

fn must_err<T: fmt::Debug, E>(
    result: Result<T, E>,
    label: &str,
) -> TestResult<E> {
    match result {
        Ok(value) => Err(test_err(format!(
            "{label}: expected Err, got Ok({value:?})"
        ))),
        Err(err) => Ok(err),
    }
}

fn assert_no_items<T: PartialEq + fmt::Debug>(items: &[T], label: &str) {
    let empty: &[T] = &[];
    assert_eq!(items, empty, "{label}");
}

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(tag: &str) -> TestResult<Self> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flowy-memory-office-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        drop(fs::remove_dir_all(&dir));
        fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn db_path(&self) -> PathBuf {
        MemoryService::default_db_path(&self.0)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn assert_no_runtime_db(&self) -> TestResult {
        assert!(
            !fs::exists(self.path("runtime.sqlite"))?,
            "memory service must never create runtime.sqlite"
        );
        Ok(())
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

fn no_canary_bytes(db_path: &Path, needles: &[&str]) -> TestResult {
    let mut os = db_path.as_os_str().to_os_string();
    os.push("-wal");
    let wal_path = PathBuf::from(os);
    let mut candidates = vec![db_path.to_path_buf()];
    if fs::exists(&wal_path)? {
        candidates.push(wal_path);
    }
    for file in candidates {
        let bytes = fs::read(&file)?;
        for needle in needles {
            let pat = needle.as_bytes();
            assert!(
                !bytes.windows(pat.len()).any(|w| w == pat),
                "leftover canary {needle} in {}",
                file.display()
            );
        }
    }
    Ok(())
}

fn open_service(dir: &ScratchDir) -> TestResult<MemoryService> {
    Ok(MemoryService::open(dir.db_path())?)
}

fn open_wal_reader(db_path: &Path) -> TestResult<Connection> {
    // Open an in-memory handle and ATTACH the real file so no disallowed
    // Connection::open* constructor is used in tests.
    let conn = Connection::open_in_memory()?;
    conn.execute(
        "ATTACH DATABASE ?1 AS pinned",
        params![db_path.to_string_lossy().as_ref()],
    )?;
    Ok(conn)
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

fn contact_in_matter(contact_id: &str, matter_id: &str) -> ManageScope {
    ManageScope::ContactInMatter {
        contact_id: contact_id.to_owned(),
        matter_id: matter_id.to_owned(),
    }
}

fn matter_and_global(id: &str) -> DialogueScope {
    DialogueScope::MatterAndGlobal {
        matter_id: id.to_owned(),
    }
}

fn sel(id: &str, rev: i64) -> PreviewSelectionRef {
    PreviewSelectionRef {
        item_id: id.to_owned(),
        expected_rev: rev,
    }
}

fn confirmed(id: &str, item: &MemoryItem) -> ConfirmedMemoryRef {
    ConfirmedMemoryRef {
        item_id: id.to_owned(),
        expected_rev: item.row_rev,
        expected_title: item.title.clone(),
        expected_body: item.body.clone(),
    }
}

fn item_input(
    subject_id: &str,
    matter_id: Option<&str>,
    category: MemoryCategory,
    title: &str,
    body: &str,
) -> CreateItemInput {
    CreateItemInput {
        subject_id: subject_id.to_owned(),
        matter_id: matter_id.map(str::to_owned),
        category,
        title: title.to_owned(),
        body: body.to_owned(),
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

fn status_input(
    scope: ManageScope,
    item_id: &str,
    rev: i64,
    status: MemoryStatus,
) -> SetItemStatusInput {
    SetItemStatusInput {
        scope,
        item_id: item_id.to_owned(),
        expected_rev: rev,
        status,
    }
}

fn forget_input(
    scope: ManageScope,
    item_id: &str,
    rev: i64,
    include_archived: bool,
) -> ForgetItemInput {
    ForgetItemInput {
        scope,
        item_id: item_id.to_owned(),
        expected_rev: rev,
        include_archived,
    }
}

fn reserve_input(
    scope: DialogueScope,
    turn_id: &str,
    session_id: &str,
    items: Vec<ConfirmedMemoryRef>,
) -> ReserveUsageInput {
    ReserveUsageInput {
        scope,
        turn_id: turn_id.to_owned(),
        session_id: session_id.to_owned(),
        items,
    }
}

fn settle_input(
    item_ids: Vec<String>,
    turn_id: &str,
    session_id: &str,
    outcome: MemoryUsageOutcome,
) -> SettleUsageInput {
    SettleUsageInput {
        item_ids,
        turn_id: turn_id.to_owned(),
        session_id: session_id.to_owned(),
        outcome,
    }
}

fn sorted_owned(ids: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = ids.iter().map(|s| (*s).to_owned()).collect();
    out.sort_unstable();
    out
}

async fn create_subject_kind(
    service: &MemoryService,
    kind: SubjectKind,
    name: &str,
    org: Option<&str>,
) -> TestResult<MemorySubject> {
    Ok(service
        .create_subject(CreateSubjectInput {
            kind,
            name: name.to_owned(),
            contact_org: org.map(str::to_owned),
        })
        .await?)
}

async fn create_matter(
    service: &MemoryService,
    name: &str,
) -> TestResult<MemorySubject> {
    create_subject_kind(service, SubjectKind::Matter, name, None).await
}

async fn create_contact(
    service: &MemoryService,
    name: &str,
    org: Option<&str>,
) -> TestResult<MemorySubject> {
    create_subject_kind(service, SubjectKind::Contact, name, org).await
}

type SeedRow<'a> = (&'a str, Option<&'a str>, MemoryCategory, &'a str, &'a str);

const fn self_row<'a>(
    category: MemoryCategory,
    title: &'a str,
    body: &'a str,
) -> SeedRow<'a> {
    (SELF_SUBJECT_ID, None, category, title, body)
}

const fn matter_row<'a>(
    matter_id: &'a str,
    category: MemoryCategory,
    title: &'a str,
    body: &'a str,
) -> SeedRow<'a> {
    (matter_id, Some(matter_id), category, title, body)
}

const fn scoped_row<'a>(
    subject_id: &'a str,
    matter_id: Option<&'a str>,
    category: MemoryCategory,
    title: &'a str,
    body: &'a str,
) -> SeedRow<'a> {
    (subject_id, matter_id, category, title, body)
}

async fn seed_items(
    service: &MemoryService,
    rows: &[SeedRow<'_>],
) -> TestResult<Vec<MemoryItem>> {
    let mut out = Vec::with_capacity(rows.len());
    for (subject_id, matter_id, category, title, body) in rows {
        out.push(
            add_item(service, subject_id, *matter_id, *category, title, body)
                .await?,
        );
    }
    Ok(out)
}

async fn add_item(
    service: &MemoryService,
    subject_id: &str,
    matter_id: Option<&str>,
    category: MemoryCategory,
    title: &str,
    body: &str,
) -> TestResult<MemoryItem> {
    Ok(service
        .create_item(item_input(subject_id, matter_id, category, title, body))
        .await?)
}

async fn add_self_item(
    service: &MemoryService,
    category: MemoryCategory,
    title: &str,
    body: &str,
) -> TestResult<MemoryItem> {
    add_item(service, SELF_SUBJECT_ID, None, category, title, body).await
}

async fn add_matter_item(
    service: &MemoryService,
    matter_id: &str,
    category: MemoryCategory,
    title: &str,
    body: &str,
) -> TestResult<MemoryItem> {
    add_item(service, matter_id, Some(matter_id), category, title, body).await
}

async fn edit_item(
    service: &MemoryService,
    scope: ManageScope,
    item_id: &str,
    rev: i64,
    category: MemoryCategory,
    title: &str,
    body: &str,
) -> TestResult<MemoryItem> {
    Ok(service
        .update_item(update_input(scope, item_id, rev, category, title, body))
        .await?)
}

async fn set_status(
    service: &MemoryService,
    scope: ManageScope,
    item_id: &str,
    rev: i64,
    status: MemoryStatus,
) -> TestResult<MemoryItem> {
    Ok(service
        .set_item_status(status_input(scope, item_id, rev, status))
        .await?)
}

async fn forget_ok(
    service: &MemoryService,
    scope: ManageScope,
    item_id: &str,
    rev: i64,
    include_archived: bool,
) -> TestResult<ForgetOutcome> {
    Ok(service
        .forget_item(forget_input(scope, item_id, rev, include_archived))
        .await?)
}

async fn archive_ok(
    service: &MemoryService,
    subject_id: &str,
    rev: i64,
) -> TestResult<MemorySubject> {
    Ok(service.archive_subject(subject_id.to_owned(), rev).await?)
}

async fn restore_ok(
    service: &MemoryService,
    subject_id: &str,
    rev: i64,
) -> TestResult<MemorySubject> {
    Ok(service.restore_subject(subject_id.to_owned(), rev).await?)
}

async fn verify_matter_id(
    service: &MemoryService,
    matter_id: &str,
) -> TestResult<Option<String>> {
    Ok(service
        .verify_active_matter(matter_id.to_owned())
        .await?
        .map(|s| s.id))
}

async fn manage_page_req(
    service: &MemoryService,
    query: ManageItemQuery,
) -> TestResult<MemoryItemPage> {
    let qgen = service.current_query_generation();
    into_fresh(service.list_manage_items(query, qgen).await?, "manage page")
}

async fn search_page(
    service: &MemoryService,
    scope: ManageScope,
    search: &str,
    limit: usize,
    offset: usize,
) -> TestResult<MemoryItemPage> {
    manage_page_req(
        service,
        ManageItemQuery {
            scope,
            search_query: search.to_owned(),
            include_muted: false,
            include_archived: false,
            page: PageRequest { limit, offset },
        },
    )
    .await
}

async fn manage_page(
    service: &MemoryService,
    scope: ManageScope,
    search: &str,
    muted: bool,
    archived: bool,
) -> TestResult<MemoryItemPage> {
    manage_page_req(
        service,
        ManageItemQuery {
            scope,
            search_query: search.to_owned(),
            include_muted: muted,
            include_archived: archived,
            page: PageRequest::default(),
        },
    )
    .await
}

async fn manage_ids(
    service: &MemoryService,
    scope: ManageScope,
    muted: bool,
    archived: bool,
) -> TestResult<Vec<String>> {
    let page = manage_page(service, scope, "", muted, archived).await?;
    let mut ids: Vec<String> = page.items.into_iter().map(|i| i.id).collect();
    ids.sort_unstable();
    Ok(ids)
}

async fn dialog_page(
    service: &MemoryService,
    scope: DialogueScope,
    search: &str,
) -> TestResult<MemoryItemPage> {
    let qgen = service.current_query_generation();
    into_fresh(
        service
            .list_dialogue_candidates(
                DialogueCandidateQuery {
                    scope,
                    search_query: search.to_owned(),
                    page: PageRequest::default(),
                },
                qgen,
            )
            .await?,
        "dialogue page",
    )
}

async fn dialog_ids(
    service: &MemoryService,
    scope: DialogueScope,
    search: &str,
) -> TestResult<Vec<String>> {
    let page = dialog_page(service, scope, search).await?;
    let mut ids: Vec<String> = page.items.into_iter().map(|i| i.id).collect();
    ids.sort_unstable();
    Ok(ids)
}

async fn item_at(
    service: &MemoryService,
    scope: ManageScope,
    item_id: &str,
    include_archived: bool,
) -> TestResult<Option<MemoryItem>> {
    let qgen = service.current_query_generation();
    into_fresh(
        service
            .get_manage_item(scope, item_id.to_owned(), include_archived, qgen)
            .await?,
        "get_manage_item",
    )
}

async fn item_req(
    service: &MemoryService,
    scope: ManageScope,
    item_id: &str,
    include_archived: bool,
) -> TestResult<MemoryItem> {
    required(
        item_at(service, scope, item_id, include_archived).await?,
        "item present",
    )
}

async fn item_gone(
    service: &MemoryService,
    scope: ManageScope,
    item_id: &str,
    include_archived: bool,
) -> TestResult {
    assert!(
        item_at(service, scope, item_id, include_archived)
            .await?
            .is_none(),
        "item {item_id} must be absent (include_archived={include_archived})"
    );
    Ok(())
}

async fn detail_of(
    service: &MemoryService,
    scope: ManageScope,
    item_id: &str,
    include_archived: bool,
) -> TestResult<ManageItemDetail> {
    let qgen = service.current_query_generation();
    let detail = into_fresh(
        service
            .get_manage_item_detail(
                scope,
                item_id.to_owned(),
                include_archived,
                qgen,
            )
            .await?,
        "get_manage_item_detail",
    )?;
    required(detail, "detail present")
}

async fn history_of(
    service: &MemoryService,
    scope: ManageScope,
    item_id: &str,
    include_archived: bool,
) -> TestResult<Vec<MemoryHistoryEntry>> {
    let qgen = service.current_query_generation();
    into_fresh(
        service
            .list_manage_item_history(
                scope,
                item_id.to_owned(),
                include_archived,
                qgen,
            )
            .await?,
        "list_manage_item_history",
    )
}

async fn usage_of(
    service: &MemoryService,
    scope: ManageScope,
    item_id: &str,
) -> TestResult<Vec<MemoryUsageRecord>> {
    let qgen = service.current_query_generation();
    into_fresh(
        service
            .list_manage_item_usage(scope, item_id.to_owned(), false, qgen)
            .await?,
        "list_manage_item_usage",
    )
}

async fn usage_empty(
    service: &MemoryService,
    scope: ManageScope,
    item_id: &str,
) -> TestResult {
    let rows = usage_of(service, scope, item_id).await?;
    assert_no_items(&rows, "memory_usage must be empty");
    Ok(())
}

async fn preview_at(
    service: &MemoryService,
    scope: DialogueScope,
    sels: Vec<PreviewSelectionRef>,
) -> TestResult<DialoguePreviewResolution> {
    let qgen = service.current_query_generation();
    into_fresh(
        service.resolve_dialogue_preview(scope, sels, qgen).await?,
        "resolve_dialogue_preview",
    )
}

fn assert_preview_kinds(res: &DialoguePreviewResolution, want: &[&str]) {
    let got: Vec<&str> = res
        .items
        .iter()
        .map(|s| match s {
            PreviewItemStatus::Valid(_) => "valid",
            PreviewItemStatus::Updated { .. } => "updated",
            PreviewItemStatus::Unavailable { .. } => "unavailable",
        })
        .collect();
    assert_eq!(got.as_slice(), want, "preview status sequence mismatch");
}

fn sels(pairs: &[(&str, i64)]) -> Vec<PreviewSelectionRef> {
    pairs.iter().map(|(id, rev)| sel(id, *rev)).collect()
}

async fn preview_eq(
    service: &MemoryService,
    scope: DialogueScope,
    pairs: &[(&str, i64)],
    want: &[&str],
) -> TestResult<DialoguePreviewResolution> {
    let res = preview_at(service, scope, sels(pairs)).await?;
    assert_preview_kinds(&res, want);
    Ok(res)
}

fn assert_is_stale<T>(
    outcome: ScopedReadOutcome<T>,
    req_gen: u64,
    current: Option<u64>,
) {
    assert!(
        matches!(
            outcome,
            ScopedReadOutcome::Stale { requested_generation, current_generation }
                if requested_generation == req_gen
                    && current.is_none_or(|c| current_generation == c)
        ),
        "expected stale read for generation {req_gen}"
    );
}

async fn stale_get(
    service: &MemoryService,
    scope: ManageScope,
    item_id: &str,
    req_gen: u64,
    current: Option<u64>,
) -> TestResult {
    let out = service
        .get_manage_item(scope, item_id.to_owned(), false, req_gen)
        .await?;
    assert_is_stale(out, req_gen, current);
    Ok(())
}

async fn stale_list(
    service: &MemoryService,
    scope: DialogueScope,
    req_gen: u64,
    current: Option<u64>,
) -> TestResult {
    let out = service
        .list_dialogue_candidates(
            DialogueCandidateQuery {
                scope,
                search_query: String::new(),
                page: PageRequest::default(),
            },
            req_gen,
        )
        .await?;
    assert_is_stale(out, req_gen, current);
    Ok(())
}

async fn stale_preview(
    service: &MemoryService,
    scope: DialogueScope,
    pairs: &[(&str, i64)],
    req_gen: u64,
) -> TestResult {
    let out = service
        .resolve_dialogue_preview(scope, sels(pairs), req_gen)
        .await?;
    assert_is_stale(out, req_gen, None);
    Ok(())
}

async fn manage_ids_eq(
    service: &MemoryService,
    scope: ManageScope,
    muted: bool,
    archived: bool,
    expected: &[&str],
) -> TestResult {
    assert_eq!(
        manage_ids(service, scope, muted, archived).await?,
        sorted_owned(expected),
        "manage ids mismatch"
    );
    Ok(())
}

async fn dialog_ids_eq(
    service: &MemoryService,
    scope: DialogueScope,
    expected: &[&str],
) -> TestResult {
    assert_eq!(
        dialog_ids(service, scope, "").await?,
        sorted_owned(expected),
        "dialogue ids mismatch"
    );
    Ok(())
}

async fn search_ids_eq(
    service: &MemoryService,
    scope: DialogueScope,
    search: &str,
    expected: &[&str],
) -> TestResult {
    assert_eq!(
        dialog_ids(service, scope, search).await?,
        sorted_owned(expected),
        "dialogue search {search:?} ids mismatch"
    );
    Ok(())
}

async fn assert_no_canary_in_previews(
    service: &MemoryService,
    scope: DialogueScope,
    canary: &str,
) -> TestResult {
    let page = dialog_page(service, scope, "").await?;
    for s in &page.items {
        assert!(
            !s.body_preview.contains(canary),
            "canary {canary} leaked into preview"
        );
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
enum ErrKind {
    NotFound,
    InvalidScope,
    Validation,
    Conflict { expected: i64, current: i64 },
    AnyConflict,
}

const NF: ErrKind = ErrKind::NotFound;
const VLD: ErrKind = ErrKind::Validation;
const INV_SCOPE: ErrKind = ErrKind::InvalidScope;

const fn conflict(expected: i64, current: i64) -> ErrKind {
    ErrKind::Conflict { expected, current }
}

const fn matches_err_kind(err: &MemoryError, kind: ErrKind) -> bool {
    match kind {
        ErrKind::NotFound => matches!(err, MemoryError::NotFound),
        ErrKind::InvalidScope => {
            matches!(err, MemoryError::InvalidScope { .. })
        }
        ErrKind::Validation => matches!(err, MemoryError::Validation { .. }),
        ErrKind::Conflict { expected, current } => matches!(
            err,
            MemoryError::Conflict {
                expected_rev,
                current_rev,
            } if *expected_rev == expected && *current_rev == current
        ),
        ErrKind::AnyConflict => matches!(err, MemoryError::Conflict { .. }),
    }
}

#[derive(Clone, Debug)]
enum ItemWrite {
    Update {
        rev: i64,
        category: MemoryCategory,
        title: &'static str,
        body: &'static str,
    },
    Status {
        rev: i64,
        status: MemoryStatus,
    },
    Forget {
        rev: i64,
        include_archived: bool,
    },
    History {
        include_archived: bool,
    },
    Usage {
        include_archived: bool,
    },
}

const fn w_upd_cat(
    category: MemoryCategory,
    rev: i64,
    title: &'static str,
    body: &'static str,
) -> ItemWrite {
    ItemWrite::Update {
        rev,
        category,
        title,
        body,
    }
}

const fn w_upd(rev: i64, title: &'static str, body: &'static str) -> ItemWrite {
    w_upd_cat(FACT, rev, title, body)
}

const fn w_stat(rev: i64, status: MemoryStatus) -> ItemWrite {
    ItemWrite::Status { rev, status }
}

const fn w_fgt(rev: i64, include_archived: bool) -> ItemWrite {
    ItemWrite::Forget {
        rev,
        include_archived,
    }
}

const fn w_hist(include_archived: bool) -> ItemWrite {
    ItemWrite::History { include_archived }
}

const fn w_usg(include_archived: bool) -> ItemWrite {
    ItemWrite::Usage { include_archived }
}

async fn run_write(
    service: &MemoryService,
    scope: ManageScope,
    item_id: &str,
    write: &ItemWrite,
) -> TestResult<MemoryError> {
    let qgen = service.current_query_generation();
    let res = match write {
        ItemWrite::Update {
            rev,
            category,
            title,
            body,
        } => service
            .update_item(update_input(
                scope, item_id, *rev, *category, title, body,
            ))
            .await
            .map(|_| ()),
        ItemWrite::Status { rev, status } => service
            .set_item_status(status_input(scope, item_id, *rev, *status))
            .await
            .map(|_| ()),
        ItemWrite::Forget {
            rev,
            include_archived,
        } => service
            .forget_item(forget_input(scope, item_id, *rev, *include_archived))
            .await
            .map(|_| ()),
        ItemWrite::History { include_archived } => service
            .list_manage_item_history(
                scope,
                item_id.to_owned(),
                *include_archived,
                qgen,
            )
            .await
            .map(|_| ()),
        ItemWrite::Usage { include_archived } => service
            .list_manage_item_usage(
                scope,
                item_id.to_owned(),
                *include_archived,
                qgen,
            )
            .await
            .map(|_| ()),
    };
    must_err(res, "expected rejected item operation")
}

async fn writes_fail(
    service: &MemoryService,
    scope: ManageScope,
    item_id: &str,
    cases: &[(ItemWrite, ErrKind)],
) -> TestResult {
    for (write, kind) in cases {
        let err = run_write(service, scope.clone(), item_id, write).await?;
        assert!(
            matches_err_kind(&err, *kind),
            "expected {kind:?}, got {err:?}"
        );
    }
    Ok(())
}

fn cref(item: &MemoryItem) -> Vec<ConfirmedMemoryRef> {
    vec![confirmed(&item.id, item)]
}

async fn reserve_ok(
    service: &MemoryService,
    scope: DialogueScope,
    turn_id: &str,
    sess: &str,
    items: Vec<ConfirmedMemoryRef>,
) -> TestResult<ReservedUsageBatch> {
    Ok(service
        .reserve_memory_usage(reserve_input(scope, turn_id, sess, items))
        .await?)
}

async fn reserve_fail(
    service: &MemoryService,
    scope: DialogueScope,
    turn_id: &str,
    sess: &str,
    items: Vec<ConfirmedMemoryRef>,
    kind: ErrKind,
) -> TestResult {
    let err = must_err(
        service
            .reserve_memory_usage(reserve_input(scope, turn_id, sess, items))
            .await,
        turn_id,
    )?;
    assert!(
        matches_err_kind(&err, kind),
        "{turn_id}: expected {kind:?}, got {err:?}"
    );
    Ok(())
}

async fn settle_count(
    service: &MemoryService,
    item_ids: Vec<String>,
    turn_id: &str,
    sess: &str,
    outcome: MemoryUsageOutcome,
) -> TestResult<usize> {
    Ok(service
        .settle_memory_usage(settle_input(item_ids, turn_id, sess, outcome))
        .await?)
}

async fn create_fail(
    service: &MemoryService,
    input: CreateItemInput,
    kind: ErrKind,
    label: &str,
) -> TestResult<MemoryError> {
    let err = must_err(service.create_item(input).await, label)?;
    assert!(
        matches_err_kind(&err, kind),
        "{label}: expected {kind:?}, got {err:?}"
    );
    Ok(err)
}

async fn self_excerpt(
    service: &MemoryService,
    category: MemoryCategory,
    title: &str,
    body: &str,
    excerpt: &str,
) -> TestResult<MemoryItem> {
    Ok(service
        .create_item_with_excerpt(
            item_input(SELF_SUBJECT_ID, None, category, title, body),
            Some(excerpt.to_owned()),
        )
        .await?)
}

async fn matter_excerpt(
    service: &MemoryService,
    matter_id: &str,
    category: MemoryCategory,
    title: &str,
    body: &str,
    excerpt: &str,
) -> TestResult<MemoryItem> {
    Ok(service
        .create_item_with_excerpt(
            item_input(matter_id, Some(matter_id), category, title, body),
            Some(excerpt.to_owned()),
        )
        .await?)
}

fn assert_gate_stale(service: &MemoryService, epoch: u64) {
    let fired = Cell::new(false);
    let gate = service.with_delivery_gate(epoch, || {
        fired.set(true);
        Ok::<(), ()>(())
    });
    assert!(
        matches!(gate, Err(MemoryError::Conflict { .. })),
        "stale epoch gate must conflict"
    );
    assert!(!fired.get(), "delivery closure ran on stale mutation_epoch");
}

// ---------------------------------------------------------------------------
// 1. 本人明确保存 (M-SAVE 类，服务层真实写入与范围/持久化契约)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn office_save_01_self_global_explicit_save_persists_across_reopen()
-> TestResult {
    let dir = ScratchDir::new("save-01")?;
    let service = open_service(&dir)?;
    let matter = create_matter(&service, "青禾一期").await?;

    let gen_before = service.current_query_generation();
    let body = "周报金额统一用人民币含税口径 S01_CANARY_SELF";
    let saved = service
        .create_item(item_input(
            SELF_SUBJECT_ID,
            None,
            PREF,
            "周报金额口径",
            body,
        ))
        .await?;

    assert_eq!(saved.row_rev, 1);
    assert_eq!(saved.subject_id, SELF_SUBJECT_ID);
    assert_eq!(saved.matter_id, None);
    assert_eq!(saved.status, ACTIVE);
    assert_eq!(saved.category, PREF);
    assert!(service.current_query_generation() > gen_before);

    let page = manage_page(&service, SELF_SCOPE, "", false, false).await?;
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].body_preview, body);
    assert!(!page.items[0].body_truncated);
    assert!(!page.has_more);

    let detail = detail_of(&service, SELF_SCOPE, &saved.id, false).await?;
    assert_eq!(
        detail.source_excerpt, None,
        "create_item has no source excerpt"
    );
    assert_eq!(detail.item.body, body);

    dialog_ids_eq(&service, GLOBAL_DIALOG, &[&saved.id]).await?;
    dialog_ids_eq(&service, matter_dialog(&matter.id), &[]).await?;
    dialog_ids_eq(&service, matter_and_global(&matter.id), &[&saved.id])
        .await?;
    preview_eq(&service, GLOBAL_DIALOG, &[(&saved.id, 1)], &["valid"]).await?;

    drop(service);
    let reopened = open_service(&dir)?;
    let after = item_at(&reopened, SELF_SCOPE, &saved.id, false).await?;
    assert_eq!(
        after.map(|i| (i.row_rev, i.body)),
        Some((1, body.to_owned()))
    );
    let hist = history_of(&reopened, SELF_SCOPE, &saved.id, false).await?;
    assert_no_items(&hist, "freshly saved item has empty history");
    dir.assert_no_runtime_db()?;
    Ok(())
}

#[tokio::test]
async fn office_save_02_matter_scoped_explicit_save_isolated_from_global_and_other_matter()
-> TestResult {
    let dir = ScratchDir::new("save-02")?;
    let service = open_service(&dir)?;
    let ma = create_matter(&service, "青禾一期").await?;
    let mb = create_matter(&service, "星辰二期").await?;

    let items = seed_items(
        &service,
        &[
            matter_row(&ma.id, FACT, "合同含税价", "32万含税 S02_FACT_A"),
            matter_row(
                &ma.id,
                REDLINE,
                "报价审批线",
                "低于30万须总监审批 S02_RED_A",
            ),
        ],
    )
    .await?;
    for item in &items {
        assert_eq!(item.matter_id.as_deref(), Some(ma.id.as_str()));
    }
    let expected_a = sorted_owned(&[&items[0].id, &items[1].id]);

    assert_eq!(
        dialog_ids(&service, matter_dialog(&ma.id), "").await?,
        expected_a
    );
    dialog_ids_eq(&service, matter_dialog(&mb.id), &[]).await?;
    dialog_ids_eq(&service, GLOBAL_DIALOG, &[]).await?;
    assert_eq!(
        dialog_ids(&service, matter_and_global(&ma.id), "").await?,
        expected_a
    );
    dialog_ids_eq(&service, matter_and_global(&mb.id), &[]).await?;
    assert_eq!(
        manage_ids(&service, matter_manage(&ma.id), false, false).await?,
        expected_a
    );
    manage_ids_eq(&service, SELF_SCOPE, false, false, &[]).await?;
    assert_eq!(
        verify_matter_id(&service, &ma.id).await?,
        Some(ma.id.clone())
    );
    assert_eq!(verify_matter_id(&service, "matter-not-exist").await?, None);

    drop(service);
    let reopened = open_service(&dir)?;
    assert_eq!(
        dialog_ids(&reopened, matter_dialog(&ma.id), "").await?,
        expected_a
    );
    dialog_ids_eq(&reopened, matter_dialog(&mb.id), &[]).await?;
    Ok(())
}

struct Save03Fixture<'a> {
    scope: ManageScope,
    matter_id: &'a str,
    item_id: &'a str,
    body: &'a str,
    excerpt: &'a str,
    canary_tail: &'a str,
}

async fn check_save03(
    svc: &MemoryService,
    f: &Save03Fixture<'_>,
) -> TestResult {
    let detail = detail_of(svc, f.scope.clone(), f.item_id, false).await?;
    assert_eq!(detail.item.body, f.body);
    assert_eq!(detail.source_excerpt.as_deref(), Some(f.excerpt));

    let mpage = manage_page(svc, f.scope.clone(), "", false, false).await?;
    assert_eq!(mpage.items.len(), 1);
    assert!(mpage.items[0].body_truncated);
    assert_eq!(mpage.items[0].body_preview.chars().count(), 200);
    assert!(!mpage.items[0].body_preview.contains(f.canary_tail));

    preview_eq(
        svc,
        matter_dialog(f.matter_id),
        &[(f.item_id, 1)],
        &["valid"],
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn office_save_03_confirmed_excerpt_saved_detail_only_and_summary_preview_bounded()
-> TestResult {
    let dir = ScratchDir::new("save-03")?;
    let service = open_service(&dir)?;
    let matter = create_matter(&service, "北辰审计").await?;
    let scope = matter_manage(&matter.id);

    let canary_tail = "EXCERPT_TAIL_SECRET_7701";
    let body =
        format!("{}{}", "Q".repeat(280 - canary_tail.len()), canary_tail);
    assert_eq!(body.len(), 280);
    let excerpt =
        "  原始记录：32万 只供试算，不要报价 🚫\r\n第二行保留空格  \n";

    let item = matter_excerpt(
        &service,
        &matter.id,
        REDLINE,
        "试算红线",
        &body,
        excerpt,
    )
    .await?;
    let no_exc = add_self_item(
        &service,
        NOTE,
        "无摘录确认保存",
        "仅正文确认 S03_NO_EXCERPT",
    )
    .await?;

    let fixture = Save03Fixture {
        scope: scope.clone(),
        matter_id: &matter.id,
        item_id: &item.id,
        body: &body,
        excerpt,
        canary_tail,
    };
    check_save03(&service, &fixture).await?;
    manage_ids_eq(&service, SELF_SCOPE, false, false, &[&no_exc.id]).await?;
    let self_detail =
        detail_of(&service, SELF_SCOPE, &no_exc.id, false).await?;
    assert_eq!(self_detail.source_excerpt, None);

    drop(service);
    let reopened = open_service(&dir)?;
    check_save03(&reopened, &fixture).await?;
    let d = detail_of(&reopened, scope, &item.id, false).await?;
    assert_eq!(d.source_excerpt.as_deref(), Some(excerpt));
    assert_eq!(d.item.body, body);
    assert_eq!(d.item.row_rev, 1);
    Ok(())
}

#[tokio::test]
async fn office_save_04_ambiguous_or_mismatched_scope_binding_rejected_with_zero_writes()
-> TestResult {
    let dir = ScratchDir::new("save-04")?;
    let db_path = dir.db_path();
    let service = open_service(&dir)?;
    let ma = create_matter(&service, "同名事项").await?;
    let mb = create_matter(&service, "另一事项").await?;
    let c = create_contact(&service, "陈静", Some("法务部")).await?;
    let canary = "S04_AMBIGUOUS_BODY_CANARY";

    let cases = [
        ("self with matter_id", SELF_SUBJECT_ID, Some(ma.id.as_str())),
        ("matter A bound to B", ma.id.as_str(), Some(mb.id.as_str())),
        ("matter without matter_id", ma.id.as_str(), None),
        (
            "contact matter_id -> contact",
            c.id.as_str(),
            Some(c.id.as_str()),
        ),
        ("nonexistent subject", "sub-does-not-exist", None),
        (
            "contact with missing matter",
            c.id.as_str(),
            Some("matter-missing"),
        ),
    ];
    let gen_before = service.current_query_generation();
    for (label, subject_id, matter_id) in cases {
        let err = create_fail(
            &service,
            item_input(
                subject_id,
                matter_id,
                FACT,
                "范围不明确请求",
                &format!("{label} {canary}"),
            ),
            INV_SCOPE,
            label,
        )
        .await?;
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
    drop(service);

    // Sub-case 2: temporary trial without explicit long-term confirmation -> 0 real writes.
    let trial_canary = "S04_TEMP_TRIAL";
    let temporary_trial_text =
        format!("本次先按临时口径试算，不要存长期记忆 {trial_canary}");
    let reopened = open_service(&dir)?;
    let trial_gen = reopened.current_query_generation();
    for scope in [
        SELF_SCOPE,
        matter_manage(&ma.id),
        matter_manage(&mb.id),
        contact_manage(&c.id),
    ] {
        manage_ids_eq(&reopened, scope, true, true, &[]).await?;
    }
    search_ids_eq(&reopened, matter_dialog(&ma.id), &temporary_trial_text, &[])
        .await?;
    search_ids_eq(&reopened, GLOBAL_DIALOG, trial_canary, &[]).await?;
    dialog_ids_eq(&reopened, GLOBAL_DIALOG, &[]).await?;
    assert_eq!(
        reopened.current_query_generation(),
        trial_gen,
        "temporary trial without explicit confirmation must write 0 rows"
    );
    drop(reopened);
    no_canary_bytes(&db_path, &[canary, trial_canary])?;
    Ok(())
}

#[tokio::test]
async fn office_save_05_invalid_or_archived_target_write_fails_cleanly_without_partial_rows()
-> TestResult {
    let dir = ScratchDir::new("save-05")?;
    let db_path = dir.db_path();
    let service = open_service(&dir)?;
    let ma = create_matter(&service, "已归档项目").await?;
    let c = create_contact(&service, "周航", None).await?;
    archive_ok(&service, &ma.id, ma.row_rev).await?;
    archive_ok(&service, &c.id, c.row_rev).await?;

    let canary = "S05_SECRET_CANARY_BODY";
    let long_body = format!("{}{}", "长".repeat(MAX_ITEM_BODY_CHARS), canary);
    let long_title = format!("{}{}", "标".repeat(MAX_ITEM_TITLE_CHARS), canary);
    let nul_body = format!("abc\0{canary}");
    let table = [
        (
            ma.id.as_str(),
            Some(ma.id.as_str()),
            "归档事项写入",
            "内容",
            INV_SCOPE,
        ),
        (c.id.as_str(), None, "归档联系人写入", "内容", INV_SCOPE),
        (
            c.id.as_str(),
            Some(ma.id.as_str()),
            "归档事项下联系人写入",
            "内容",
            INV_SCOPE,
        ),
        (SELF_SUBJECT_ID, None, long_title.as_str(), "内容", VLD),
        (SELF_SUBJECT_ID, None, "超长正文", long_body.as_str(), VLD),
        (SELF_SUBJECT_ID, None, "   ", "空白标题正文", VLD),
        (SELF_SUBJECT_ID, None, "含NUL正文", nul_body.as_str(), VLD),
    ];
    let gen_before = service.current_query_generation();
    for (subject_id, matter_id, title, body, kind) in table {
        create_fail(
            &service,
            item_input(subject_id, matter_id, FACT, title, body),
            kind,
            title,
        )
        .await?;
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
    let reopened = open_service(&dir)?;
    for scope in [SELF_SCOPE, matter_manage(&ma.id), contact_manage(&c.id)] {
        manage_ids_eq(&reopened, scope, true, true, &[]).await?;
    }
    drop(reopened);
    no_canary_bytes(&db_path, &[canary])?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. 纠正含并发旧rev (M-COR 类)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn office_correct_01_explicit_correction_records_history_and_invalidates_old_generation()
-> TestResult {
    let dir = ScratchDir::new("cor-01")?;
    let service = open_service(&dir)?;
    let item = self_excerpt(
        &service,
        FACT,
        "报价口径",
        "32万含税 COR1_V1",
        "用户原话：32万含税",
    )
    .await?;
    let gen_before = service.current_query_generation();

    let updated = edit_item(
        &service,
        SELF_SCOPE,
        &item.id,
        1,
        PREF,
        "报价口径（修订）",
        "33万不含税 COR1_V2",
    )
    .await?;
    assert_eq!(updated.row_rev, 2);
    assert_eq!(updated.category, PREF);
    assert_eq!(updated.title, "报价口径（修订）");
    assert_eq!(updated.body, "33万不含税 COR1_V2");
    assert_eq!(updated.created_at_ms, item.created_at_ms);
    assert!(updated.updated_at_ms >= item.updated_at_ms);
    assert!(service.current_query_generation() > gen_before);

    assert!(matches!(
        service
            .get_manage_item(SELF_SCOPE, item.id.clone(), false, gen_before)
            .await?,
        ScopedReadOutcome::Stale { requested_generation, current_generation }
            if requested_generation == gen_before && current_generation > gen_before
    ));

    let hist = history_of(&service, SELF_SCOPE, &item.id, false).await?;
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].row_rev, 1);
    assert_eq!(hist[0].prev_title, "报价口径");
    assert_eq!(hist[0].prev_body, "32万含税 COR1_V1");
    assert_eq!(hist[0].prev_category, FACT);

    let detail = detail_of(&service, SELF_SCOPE, &item.id, false).await?;
    assert_eq!(detail.item.body, "33万不含税 COR1_V2");
    assert_eq!(detail.source_excerpt.as_deref(), Some("用户原话：32万含税"));

    drop(service);
    let reopened = open_service(&dir)?;
    let after = item_at(&reopened, SELF_SCOPE, &item.id, false).await?;
    assert_eq!(after.map(|i| i.body), Some("33万不含税 COR1_V2".to_owned()));
    assert_eq!(
        history_of(&reopened, SELF_SCOPE, &item.id, false)
            .await?
            .len(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn office_correct_02_concurrent_same_rev_corrections_exactly_one_wins_twenty_rounds()
-> TestResult {
    let dir = ScratchDir::new("cor-02")?;
    let service = open_service(&dir)?;

    for round in 0..20_i64 {
        let base = add_self_item(
            &service,
            FACT,
            "并发基准",
            &format!("并发基准 rev1 round={round}"),
        )
        .await?;
        let h1 = service.clone();
        let h2 = service.clone();
        let body_a = format!("并发决定A round={round}");
        let body_b = format!("并发决定B round={round}");
        let (ra, rb) = tokio::join!(
            h1.update_item(update_input(
                SELF_SCOPE,
                &base.id,
                base.row_rev,
                FACT,
                "并发结果",
                &body_a
            )),
            h2.update_item(update_input(
                SELF_SCOPE,
                &base.id,
                base.row_rev,
                FACT,
                "并发结果",
                &body_b
            )),
        );

        let winner_body = match (ra, rb) {
            (
                Ok(a),
                Err(MemoryError::Conflict {
                    expected_rev: 1,
                    current_rev: 2,
                }),
            ) => {
                assert_eq!(a.row_rev, 2);
                body_a.clone()
            }
            (
                Err(MemoryError::Conflict {
                    expected_rev: 1,
                    current_rev: 2,
                }),
                Ok(b),
            ) => {
                assert_eq!(b.row_rev, 2);
                body_b.clone()
            }
            (ra, rb) => {
                return Err(test_err(format!(
                    "round {round}: expected 1 winner and 1 Conflict, got {ra:?} / {rb:?}"
                )));
            }
        };
        let final_item =
            item_req(&service, SELF_SCOPE, &base.id, false).await?;
        assert_eq!(final_item.row_rev, 2);
        assert_eq!(
            final_item.body, winner_body,
            "loser overwrote winner in round {round}"
        );

        let hist = history_of(&service, SELF_SCOPE, &base.id, false).await?;
        assert_eq!(
            hist.len(),
            1,
            "loser must not append history in round {round}"
        );
        assert_eq!(
            (hist[0].row_rev, hist[0].prev_body.as_str()),
            (1, base.body.as_str())
        );

        writes_fail(
            &service,
            SELF_SCOPE,
            &base.id,
            &[(w_upd(0, "非法rev", "不应写入"), VLD)],
        )
        .await?;
        assert_eq!(
            item_req(&service, SELF_SCOPE, &base.id, false)
                .await?
                .row_rev,
            2
        );
    }
    Ok(())
}

#[tokio::test]
async fn office_correct_03_stale_late_writes_and_old_summary_preview_cannot_overwrite_newer_rev()
-> TestResult {
    let dir = ScratchDir::new("cor-03")?;
    let service = open_service(&dir)?;
    let item = add_self_item(&service, FACT, "交付日期", "v1: 5月10日").await?;
    for (rev, body) in [(1_i64, "v2: 5月17日"), (2, "v3: 5月24日")] {
        let u = edit_item(
            &service,
            SELF_SCOPE,
            &item.id,
            rev,
            FACT,
            "交付日期",
            body,
        )
        .await?;
        assert_eq!(u.row_rev, rev + 1);
    }

    let gen_at_r3 = service.current_query_generation();
    for stale_rev in [1_i64, 2] {
        writes_fail(
            &service,
            SELF_SCOPE,
            &item.id,
            &[(
                w_upd(stale_rev, "交付日期", "迟到旧模型建议回滚"),
                conflict(stale_rev, 3),
            )],
        )
        .await?;
    }
    assert!(matches!(
        service
            .set_item_status(status_input(SELF_SCOPE, &item.id, 2, MUTED))
            .await,
        Err(MemoryError::Conflict {
            expected_rev: 2,
            current_rev: 3
        })
    ));
    assert_eq!(
        service.current_query_generation(),
        gen_at_r3,
        "failed stale mutations must not bump query_generation"
    );

    let cur = item_req(&service, SELF_SCOPE, &item.id, false).await?;
    assert_eq!((cur.body.as_str(), cur.status), ("v3: 5月24日", ACTIVE));

    preview_eq(
        &service,
        GLOBAL_DIALOG,
        &[(&item.id, 1), (&item.id, 3)],
        &["updated"],
    )
    .await?;
    for (rev, want_kind) in [(1_i64, "updated"), (2, "updated"), (3, "valid")] {
        let res = preview_eq(
            &service,
            GLOBAL_DIALOG,
            &[(&item.id, rev)],
            &[want_kind],
        )
        .await?;
        if let PreviewItemStatus::Updated { current_rev, .. } = &res.items[0] {
            assert_eq!(*current_rev, 3);
        }
    }

    let hist = history_of(&service, SELF_SCOPE, &item.id, false).await?;
    assert_eq!(hist.len(), 2);
    assert_eq!(
        (hist[0].row_rev, hist[0].prev_body.as_str()),
        (2, "v2: 5月17日")
    );
    assert_eq!(
        (hist[1].row_rev, hist[1].prev_body.as_str()),
        (1, "v1: 5月10日")
    );
    Ok(())
}

#[tokio::test]
async fn office_correct_04_temporary_trial_does_not_mutate_long_term_preference_until_explicit_correction()
-> TestResult {
    let dir = ScratchDir::new("cor-04")?;
    let service = open_service(&dir)?;
    let matter = create_matter(&service, "经营分析月报").await?;
    let scope = matter_manage(&matter.id);
    let p0 = add_matter_item(
        &service,
        &matter.id,
        PREF,
        "报表默认大区口径",
        "长期默认华东大区口径 COR4_P0",
    )
    .await?;

    // Turn 1: temporary trial only -> read-only trial lookup and real state checks.
    let trial_probe = "COR4_TRIAL_NORTH_881";
    let trial_only_text =
        format!("这次报表先按华北大区试算，别改长期设置 {trial_probe}");
    let gen_trial = service.current_query_generation();
    let epoch_trial = service.current_mutation_epoch();
    for query in [trial_only_text.as_str(), trial_probe, "华北"] {
        search_ids_eq(&service, matter_dialog(&matter.id), query, &[]).await?;
    }
    search_ids_eq(&service, matter_dialog(&matter.id), "华东", &[&p0.id])
        .await?;
    let after = item_req(&service, scope.clone(), &p0.id, false).await?;
    assert_eq!(
        (after.row_rev, after.body.as_str(), after.updated_at_ms),
        (1, p0.body.as_str(), p0.updated_at_ms)
    );
    let hist = history_of(&service, scope.clone(), &p0.id, false).await?;
    assert_no_items(&hist, "history after trial");
    assert_eq!(
        service.current_query_generation(),
        gen_trial,
        "trial changed query_generation"
    );
    assert_eq!(
        service.current_mutation_epoch(),
        epoch_trial,
        "trial entered mutation gate"
    );

    // Unconfirmed guessed revision write is rejected without touching P0 or query_generation.
    writes_fail(
        &service,
        scope.clone(),
        &p0.id,
        &[(
            w_upd_cat(PREF, 99, "报表默认大区口径", "华北大区口径（误写）"),
            conflict(99, 1),
        )],
    )
    .await?;
    assert_eq!(service.current_query_generation(), gen_trial);

    // Turn 2: explicit long-term correction -> rev bumps, immutable matter scope kept.
    let corrected = edit_item(
        &service,
        scope,
        &p0.id,
        1,
        PREF,
        "报表默认大区口径",
        "长期默认华南大区口径 COR4_P2",
    )
    .await?;
    assert_eq!(corrected.row_rev, 2);
    assert_eq!(corrected.matter_id.as_deref(), Some(matter.id.as_str()));
    assert_eq!(corrected.subject_id, matter.id);

    for (rev, want_kind) in [(1_i64, "updated"), (2, "valid")] {
        preview_eq(
            &service,
            matter_dialog(&matter.id),
            &[(&p0.id, rev)],
            &[want_kind],
        )
        .await?;
    }
    manage_ids_eq(&service, SELF_SCOPE, false, false, &[]).await?;
    Ok(())
}

#[tokio::test]
async fn office_correct_05_candidate_correction_before_delivery_blocks_stale_epoch_and_reservation()
-> TestResult {
    let dir = ScratchDir::new("cor-05")?;
    let service = open_service(&dir)?;
    let clone = service.clone();
    let item =
        add_self_item(&service, FACT, "运费政策", "满99包邮 COR5_V1").await?;
    let gen0 = service.current_query_generation();
    let epoch0 = service.current_mutation_epoch();

    let fired = Cell::new(false);
    let gate_before = service.with_delivery_gate(epoch0, || {
        fired.set(true);
        Ok::<(), ()>(())
    });
    assert!(matches!(gate_before, Ok(Ok(()))) && fired.get());

    let updated = edit_item(
        &clone,
        SELF_SCOPE,
        &item.id,
        1,
        FACT,
        "运费政策",
        "满199包邮 COR5_V2",
    )
    .await?;
    assert_eq!(updated.row_rev, 2);
    assert!(service.current_mutation_epoch() > epoch0);
    assert!(service.current_query_generation() > gen0);

    assert_gate_stale(&service, epoch0);
    assert!(matches!(
        service
            .get_manage_item(SELF_SCOPE, item.id.clone(), false, gen0)
            .await?,
        ScopedReadOutcome::Stale { .. }
    ));

    reserve_fail(
        &service,
        GLOBAL_DIALOG,
        "turn-cor5-stale",
        "sess-cor5",
        cref(&item),
        conflict(1, 2),
    )
    .await?;

    let mut tampered = confirmed(&item.id, &updated);
    tampered.expected_body = "被篡改的运费口径".to_owned();
    reserve_fail(
        &service,
        GLOBAL_DIALOG,
        "turn-cor5-tamper",
        "sess-cor5",
        vec![tampered],
        ErrKind::AnyConflict,
    )
    .await?;
    usage_empty(&service, SELF_SCOPE, &item.id).await?;

    let ok_batch = reserve_ok(
        &service,
        GLOBAL_DIALOG,
        "turn-cor5-ok",
        "sess-cor5",
        cref(&updated),
    )
    .await?;
    assert_eq!(ok_batch.items.len(), 1);
    assert_eq!(ok_batch.items[0].body, updated.body);
    preview_eq(&service, GLOBAL_DIALOG, &[(&item.id, 1)], &["updated"]).await?;

    let usage = usage_of(&service, SELF_SCOPE, &item.id).await?;
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].outcome, MemoryUsageOutcome::Unknown);
    assert_eq!(usage[0].turn_id, "turn-cor5-ok");
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. 删除含重启与候选后撤权 (M-DEL 类)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn office_delete_01_forget_cascades_history_excerpt_usage_and_rejects_stale_rev()
-> TestResult {
    let dir = ScratchDir::new("del-01")?;
    let db_path = dir.db_path();
    let service = open_service(&dir)?;
    let matter = create_matter(&service, "曙光供应商").await?;
    let scope = matter_manage(&matter.id);
    let canary_v1 = "DEL1_CANARY_V1_BODY";
    let canary_v2 = "DEL1_CANARY_V2_BODY";
    let canary_exc = "DEL1_CANARY_EXCERPT_RAW";

    let item = matter_excerpt(
        &service,
        &matter.id,
        FACT,
        "结算账期",
        &format!("账期30天 {canary_v1}"),
        &format!("原邮件摘录 {canary_exc}"),
    )
    .await?;
    let body_v2 = format!("账期45天 {canary_v2}");
    let updated = edit_item(
        &service,
        scope.clone(),
        &item.id,
        1,
        FACT,
        "结算账期",
        &body_v2,
    )
    .await?;
    reserve_ok(
        &service,
        matter_dialog(&matter.id),
        "turn-del1",
        "sess-del1",
        cref(&updated),
    )
    .await?;
    assert_eq!(
        settle_count(
            &service,
            vec![item.id.clone()],
            "turn-del1",
            "sess-del1",
            MemoryUsageOutcome::Answered,
        )
        .await?,
        1
    );
    let control = add_matter_item(
        &service,
        &matter.id,
        NOTE,
        "保留项",
        "同项目对照项不删",
    )
    .await?;

    assert!(matches!(
        service
            .forget_item(forget_input(scope.clone(), &item.id, 1, false))
            .await,
        Err(MemoryError::Conflict {
            expected_rev: 1,
            current_rev: 2
        })
    ));
    item_req(&service, scope.clone(), &item.id, false).await?;

    let outcome =
        forget_ok(&service, scope.clone(), &item.id, 2, false).await?;
    assert_eq!(outcome.item_id, item.id);
    assert_eq!(outcome.cleanup.state, CleanupState::Completed);
    assert_eq!(outcome.cleanup.wal_bytes, 0);

    item_gone(&service, scope.clone(), &item.id, true).await?;
    writes_fail(
        &service,
        scope.clone(),
        &item.id,
        &[(w_hist(true), NF), (w_usg(true), NF)],
    )
    .await?;
    preview_eq(
        &service,
        matter_dialog(&matter.id),
        &[(&item.id, 2)],
        &["unavailable"],
    )
    .await?;
    manage_ids_eq(&service, scope.clone(), true, true, &[&control.id]).await?;
    assert!(
        service
            .list_subjects(SubjectKind::Matter, true)
            .await?
            .iter()
            .any(|s| s.id == matter.id)
    );

    drop(service);
    no_canary_bytes(&db_path, &[canary_v1, canary_v2, canary_exc])?;
    let reopened = open_service(&dir)?;
    manage_ids_eq(&reopened, scope, true, true, &[&control.id]).await?;
    Ok(())
}

#[tokio::test]
async fn office_delete_02_forget_survives_restart_and_stale_pre_restart_candidates_cannot_revive()
-> TestResult {
    let dir = ScratchDir::new("del-02")?;
    let service = open_service(&dir)?;
    let matter = create_matter(&service, "重启验证项目").await?;
    let scope = matter_manage(&matter.id);
    let rows = seed_items(
        &service,
        &[
            matter_row(&matter.id, FACT, "目标记忆", "删除目标 DEL2_TARGET"),
            matter_row(&matter.id, FACT, "对照记忆", "保留对照 DEL2_CONTROL"),
        ],
    )
    .await?;
    let (m1, m2) = (&rows[0], &rows[1]);

    let gen_pre = service.current_query_generation();
    assert_eq!(
        dialog_ids(&service, matter_dialog(&matter.id), "")
            .await?
            .len(),
        2
    );
    preview_eq(
        &service,
        matter_dialog(&matter.id),
        &[(&m1.id, 1), (&m2.id, 1)],
        &["valid", "valid"],
    )
    .await?;

    forget_ok(&service, scope.clone(), &m1.id, 1, false).await?;

    stale_get(&service, scope.clone(), &m1.id, gen_pre, None).await?;
    preview_eq(
        &service,
        matter_dialog(&matter.id),
        &[(&m1.id, 1), (&m2.id, 1)],
        &["unavailable", "valid"],
    )
    .await?;
    drop(service);

    for _restart_round in 0..2 {
        let reopened = open_service(&dir)?;
        dialog_ids_eq(&reopened, matter_dialog(&matter.id), &[&m2.id]).await?;
        preview_eq(
            &reopened,
            matter_dialog(&matter.id),
            &[(&m1.id, 1), (&m2.id, 1)],
            &["unavailable", "valid"],
        )
        .await?;
        let single = preview_eq(
            &reopened,
            matter_dialog(&matter.id),
            &[(&m1.id, 1)],
            &["unavailable"],
        )
        .await?;
        let PreviewItemStatus::Unavailable { item_id } = &single.items[0]
        else {
            return Err(test_err(
                "deleted item must be Unavailable".to_owned(),
            ));
        };
        assert_eq!(item_id, &m1.id);
        assert!(matches!(
            reopened
                .list_manage_item_history(
                    scope.clone(),
                    m1.id.clone(),
                    true,
                    reopened.current_query_generation(),
                )
                .await,
            Err(MemoryError::NotFound)
        ));
        item_req(&reopened, scope.clone(), &m2.id, false).await?;
    }
    dir.assert_no_runtime_db()?;
    Ok(())
}

#[tokio::test]
async fn office_delete_03_revoke_after_candidate_mute_excludes_preview_and_stale_delete_conflicts()
-> TestResult {
    let dir = ScratchDir::new("del-03")?;
    let db_path = dir.db_path();
    let service = open_service(&dir)?;
    let canary = "DEL3_MUTE_CANARY";
    let item = add_self_item(
        &service,
        PREF,
        "默认语气",
        &format!("简洁直接 {canary}"),
    )
    .await?;

    let gen_before_mute = service.current_query_generation();
    dialog_ids_eq(&service, GLOBAL_DIALOG, &[&item.id]).await?;

    let muted = set_status(&service, SELF_SCOPE, &item.id, 1, MUTED).await?;
    assert_eq!((muted.row_rev, muted.status), (2, MUTED));
    assert!(service.current_query_generation() > gen_before_mute);
    stale_list(&service, GLOBAL_DIALOG, gen_before_mute, None).await?;
    dialog_ids_eq(&service, GLOBAL_DIALOG, &[]).await?;

    for rev in [1_i64, 2] {
        preview_eq(
            &service,
            GLOBAL_DIALOG,
            &[(&item.id, rev)],
            &["unavailable"],
        )
        .await?;
    }
    assert!(
        item_at(&service, SELF_SCOPE, &item.id, false)
            .await?
            .is_some_and(|i| i.status == MUTED && i.row_rev == 2)
    );
    manage_ids_eq(&service, SELF_SCOPE, false, false, &[]).await?;
    manage_ids_eq(&service, SELF_SCOPE, true, false, &[&item.id]).await?;
    reserve_fail(
        &service,
        GLOBAL_DIALOG,
        "turn-del3-muted",
        "sess-del3",
        cref(&muted),
        NF,
    )
    .await?;
    writes_fail(
        &service,
        SELF_SCOPE,
        &item.id,
        &[(w_fgt(1, false), conflict(1, 2))],
    )
    .await?;

    let unmuted = set_status(&service, SELF_SCOPE, &item.id, 2, ACTIVE).await?;
    assert_eq!(unmuted.row_rev, 3);
    let noop = set_status(&service, SELF_SCOPE, &item.id, 3, ACTIVE).await?;
    assert_eq!(noop.row_rev, 3, "same-status set must not bump row_rev");
    dialog_ids_eq(&service, GLOBAL_DIALOG, &[&item.id]).await?;

    let remuted = set_status(&service, SELF_SCOPE, &item.id, 3, MUTED).await?;
    assert_eq!(remuted.row_rev, 4);
    let f = forget_ok(&service, SELF_SCOPE, &item.id, remuted.row_rev, false)
        .await?;
    assert_eq!(f.cleanup.state, CleanupState::Completed);
    item_gone(&service, SELF_SCOPE, &item.id, true).await?;
    drop(service);
    no_canary_bytes(&db_path, &[canary])?;
    Ok(())
}

#[tokio::test]
async fn office_delete_04_revoke_after_candidate_archive_subject_blocks_dialogue_and_delete_scope()
-> TestResult {
    let dir = ScratchDir::new("del-04")?;
    let service = open_service(&dir)?;
    let ma = create_matter(&service, "归档撤权事项").await?;
    let c = create_contact(&service, "林晓", None).await?;
    let rows = seed_items(
        &service,
        &[
            matter_row(&ma.id, FACT, "事项预算", "预算100万 DEL4_MA"),
            scoped_row(
                &c.id,
                Some(&ma.id),
                PREF,
                "联系人本项目偏好",
                "本项目只走线上会议 DEL4_CA",
            ),
            scoped_row(
                &c.id,
                None,
                PREF,
                "联系人全局偏好",
                "全局默认邮件沟通 DEL4_CG",
            ),
        ],
    )
    .await?;
    let (m_item, ca_item, cg_item) = (&rows[0], &rows[1], &rows[2]);

    dialog_ids_eq(&service, matter_dialog(&ma.id), &[&m_item.id, &ca_item.id])
        .await?;

    let archived = archive_ok(&service, &ma.id, ma.row_rev).await?;
    assert_eq!((archived.archived, archived.row_rev), (true, 2));
    assert_eq!(verify_matter_id(&service, &ma.id).await?, None);
    dialog_ids_eq(&service, matter_dialog(&ma.id), &[]).await?;
    dialog_ids_eq(&service, matter_and_global(&ma.id), &[&cg_item.id]).await?;
    preview_eq(
        &service,
        matter_dialog(&ma.id),
        &[(&m_item.id, 1), (&ca_item.id, 1)],
        &["unavailable", "unavailable"],
    )
    .await?;

    let m_scope = matter_manage(&ma.id);
    item_gone(&service, m_scope.clone(), &m_item.id, false).await?;
    item_req(&service, m_scope.clone(), &m_item.id, true).await?;
    writes_fail(
        &service,
        m_scope.clone(),
        &m_item.id,
        &[
            (w_upd(1, "改归档项", "不应成功"), NF),
            (w_fgt(1, false), NF),
        ],
    )
    .await?;
    create_fail(
        &service,
        item_input(&c.id, Some(&ma.id), FACT, "归档后新增", "不应写入"),
        INV_SCOPE,
        "create in archived matter",
    )
    .await?;

    let restored = restore_ok(&service, &ma.id, archived.row_rev).await?;
    assert!(!restored.archived);
    dialog_ids_eq(&service, matter_dialog(&ma.id), &[&m_item.id, &ca_item.id])
        .await?;
    assert_eq!(
        item_req(&service, m_scope.clone(), &m_item.id, false)
            .await?
            .row_rev,
        1
    );

    forget_ok(&service, m_scope.clone(), &m_item.id, 1, false).await?;
    archive_ok(&service, &ma.id, restored.row_rev).await?;
    let ca_scope = contact_in_matter(&c.id, &ma.id);
    writes_fail(&service, m_scope, &ca_item.id, &[(w_fgt(1, true), NF)])
        .await?;
    item_req(&service, ca_scope.clone(), &ca_item.id, true).await?;
    forget_ok(&service, ca_scope, &ca_item.id, 1, true).await?;

    drop(service);
    let reopened = open_service(&dir)?;
    manage_ids_eq(&reopened, matter_manage(&ma.id), true, true, &[]).await?;
    dialog_ids_eq(&reopened, GLOBAL_DIALOG, &[&cg_item.id]).await?;
    Ok(())
}

#[tokio::test]
async fn office_delete_05_busy_wal_forget_reports_pending_blocks_delivery_then_retry_cleans_and_reopen()
-> TestResult {
    let dir = ScratchDir::new("del-05")?;
    let db_path = dir.db_path();
    let service = open_service(&dir)?;
    let canary = "DEL5_BUSY_WAL_CANARY_9920";
    let item = add_self_item(
        &service,
        NOTE,
        "忙读清理验证",
        &format!("正文 {canary}"),
    )
    .await?;
    reserve_ok(
        &service,
        GLOBAL_DIALOG,
        "turn-del5",
        "sess-del5",
        cref(&item),
    )
    .await?;
    let epoch_before_forget = service.current_mutation_epoch();

    let reader = open_wal_reader(&db_path)?;
    reader.execute_batch("BEGIN DEFERRED;")?;
    let count: i64 = reader.query_row(
        "SELECT COUNT(*) FROM pinned.memory_item;",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(count, 1);

    let outcome = service
        .forget_item(forget_input(SELF_SCOPE, &item.id, 1, false))
        .await?;
    assert_eq!(
        outcome.cleanup.state,
        CleanupState::Pending,
        "must honestly report Pending"
    );
    assert_eq!(service.cleanup_status().await?.state, CleanupState::Pending);

    item_gone(&service, SELF_SCOPE, &item.id, true).await?;
    preview_eq(&service, GLOBAL_DIALOG, &[(&item.id, 1)], &["unavailable"])
        .await?;
    assert_gate_stale(&service, epoch_before_forget);

    assert_eq!(
        settle_count(
            &service,
            vec![item.id.clone()],
            "turn-del5",
            "sess-del5",
            MemoryUsageOutcome::NotSent,
        )
        .await?,
        0
    );
    assert!(matches!(
        service
            .settle_memory_usage(settle_input(
                vec![item.id.clone()],
                "turn-del5",
                "sess-del5",
                MemoryUsageOutcome::Unknown,
            ))
            .await,
        Err(MemoryError::Validation { .. })
    ));
    assert!(matches!(
        service
            .list_manage_item_usage(
                SELF_SCOPE,
                item.id.clone(),
                true,
                service.current_query_generation(),
            )
            .await,
        Err(MemoryError::NotFound)
    ));

    drop(reader);
    let retried = service.retry_cleanup().await?;
    assert_eq!(retried.state, CleanupState::Completed);
    assert_eq!(retried.wal_bytes, 0);

    drop(service);
    no_canary_bytes(&db_path, &[canary])?;
    let reopened = open_service(&dir)?;
    item_gone(&reopened, SELF_SCOPE, &item.id, true).await?;
    assert_eq!(
        settle_count(
            &reopened,
            vec![item.id.clone()],
            "turn-del5",
            "sess-del5",
            MemoryUsageOutcome::Answered,
        )
        .await?,
        0
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// 4. 同名不同主体 (M-NAM 类)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn office_namesake_01_same_name_contacts_crud_isolated_by_subject_id()
-> TestResult {
    let dir = ScratchDir::new("nam-01")?;
    let service = open_service(&dir)?;
    let c1 = create_contact(&service, "王芳", Some("青禾咨询")).await?;
    let c2 = create_contact(&service, "王芳", Some("青禾咨询")).await?;
    let c3_raw = create_contact(&service, "李娜", Some("青禾咨询")).await?;
    let c3 = service
        .update_subject(UpdateSubjectInput {
            subject_id: c3_raw.id.clone(),
            expected_rev: c3_raw.row_rev,
            name: "王芳".to_owned(),
            contact_org: Some("青禾咨询".to_owned()),
        })
        .await?;
    assert_ne!(c1.id, c2.id);
    assert_ne!(c2.id, c3.id);
    assert_ne!(c1.id, c3.id);
    assert_eq!(c1.name, c2.name);
    assert_eq!(c2.name, c3.name);
    let namesake_count = service
        .list_subjects(SubjectKind::Contact, false)
        .await?
        .into_iter()
        .filter(|s| s.name == "王芳")
        .count();
    assert_eq!(namesake_count, 3, "name alone cannot identify subject");

    let rows = seed_items(
        &service,
        &[
            scoped_row(&c1.id, None, PREF, "咖啡偏好", "美式不加糖 NAM1_C1"),
            scoped_row(&c2.id, None, PREF, "咖啡偏好", "拿铁燕麦奶 NAM1_C2"),
            scoped_row(&c3.id, None, PREF, "咖啡偏好", "热美式 NAM1_C3"),
        ],
    )
    .await?;
    let (i1, i2, i3) = (&rows[0], &rows[1], &rows[2]);

    let u1 = edit_item(
        &service,
        contact_manage(&c1.id),
        &i1.id,
        1,
        PREF,
        "咖啡偏好",
        "冰美式 NAM1_C1_UPD",
    )
    .await?;
    assert_eq!(u1.row_rev, 2);
    for (c, item, body) in
        [(&c2, i2, "拿铁燕麦奶 NAM1_C2"), (&c3, i3, "热美式 NAM1_C3")]
    {
        let got =
            item_req(&service, contact_manage(&c.id), &item.id, false).await?;
        assert_eq!(
            (got.row_rev, got.body.as_str(), got.status),
            (1, body, ACTIVE)
        );
    }

    for wrong in [&c2, &c3] {
        item_gone(&service, contact_manage(&wrong.id), &i1.id, false).await?;
        writes_fail(
            &service,
            contact_manage(&wrong.id),
            &i1.id,
            &[
                (w_upd_cat(PREF, 2, "串改", "串改失败"), NF),
                (w_stat(2, MUTED), NF),
                (w_fgt(2, false), NF),
            ],
        )
        .await?;
    }
    item_req(&service, contact_manage(&c1.id), &i1.id, false).await?;

    let dpage = dialog_page(&service, GLOBAL_DIALOG, "咖啡偏好").await?;
    assert_eq!(dpage.items.len(), 3);
    let valid_subjects = [c1.id.as_str(), c2.id.as_str(), c3.id.as_str()];
    for summary in &dpage.items {
        assert_eq!(summary.subject_name, "王芳");
        assert!(valid_subjects.contains(&summary.subject_id.as_str()));
    }

    forget_ok(&service, contact_manage(&c1.id), &i1.id, 2, false).await?;

    drop(service);
    let reopened = open_service(&dir)?;
    item_gone(&reopened, contact_manage(&c1.id), &i1.id, true).await?;
    item_req(&reopened, contact_manage(&c2.id), &i2.id, false).await?;
    item_req(&reopened, contact_manage(&c3.id), &i3.id, false).await?;
    Ok(())
}

#[tokio::test]
async fn office_namesake_02_same_title_three_items_disambiguation_and_bounded_paging()
-> TestResult {
    let dir = ScratchDir::new("nam-02")?;
    let service = open_service(&dir)?;
    let mut ids = Vec::new();
    for n in 1..=3 {
        let item = add_self_item(
            &service,
            NOTE,
            "周报模板",
            &format!("第{n}版结构说明 编号NAM2{n}"),
        )
        .await?;
        ids.push(item.id);
    }

    for (offset, expected_len, has_more) in
        [(0_usize, 2_usize, true), (2, 1, false)]
    {
        let page =
            search_page(&service, SELF_SCOPE, "周报模板", 2, offset).await?;
        assert_eq!(page.items.len(), expected_len);
        assert_eq!(page.has_more, has_more);
        assert_eq!((page.limit, page.offset), (2, offset));
        for summary in &page.items {
            assert!(ids.contains(&summary.id));
            assert_eq!(
                (summary.title.as_str(), summary.row_rev),
                ("周报模板", 1)
            );
        }
    }

    for (query, expected_len) in [
        ("周报模板", 3_usize),
        ("NAM2", 3_usize),
        ("%", 0_usize),
        ("_", 0_usize),
        ("周报_模板", 0_usize),
        ("   ", 3_usize),
    ] {
        let page =
            manage_page(&service, SELF_SCOPE, query, false, false).await?;
        assert_eq!(page.items.len(), expected_len, "search_query {query:?}");
    }
    manage_ids_eq(
        &service,
        SELF_SCOPE,
        false,
        false,
        &[&ids[0], &ids[1], &ids[2]],
    )
    .await?;

    forget_ok(&service, SELF_SCOPE, &ids[1], 1, false).await?;

    drop(service);
    let reopened = open_service(&dir)?;
    item_gone(&reopened, SELF_SCOPE, &ids[1], false).await?;
    for idx in [0_usize, 2] {
        let kept = item_req(&reopened, SELF_SCOPE, &ids[idx], false).await?;
        assert_eq!((kept.row_rev, kept.title.as_str()), (1, "周报模板"));
    }
    Ok(())
}

#[tokio::test]
async fn office_namesake_03_same_name_matters_verified_by_active_id_not_name()
-> TestResult {
    let dir = ScratchDir::new("nam-03")?;
    let service = open_service(&dir)?;
    let ma = create_matter(&service, "季度复盘").await?;
    let mb = create_matter(&service, "季度复盘").await?;
    assert_ne!(ma.id, mb.id);
    assert_eq!(ma.name, mb.name);

    let rows = seed_items(
        &service,
        &[
            matter_row(&ma.id, FACT, "复盘结论", "A部门结论 NAM3_A"),
            matter_row(&mb.id, FACT, "复盘结论", "B部门结论 NAM3_B"),
        ],
    )
    .await?;
    let (ia, ib) = (&rows[0], &rows[1]);

    dialog_ids_eq(&service, matter_dialog(&ma.id), &[&ia.id]).await?;
    dialog_ids_eq(&service, matter_dialog(&mb.id), &[&ib.id]).await?;
    assert_eq!(
        verify_matter_id(&service, &ma.id).await?,
        Some(ma.id.clone())
    );
    assert_eq!(
        verify_matter_id(&service, &mb.id).await?,
        Some(mb.id.clone())
    );

    create_fail(
        &service,
        item_input(&ma.id, Some(&mb.id), FACT, "错绑", "错绑事项"),
        INV_SCOPE,
        "same-name mismatched matter binding",
    )
    .await?;

    writes_fail(
        &service,
        matter_manage(&mb.id),
        &ia.id,
        &[(w_upd(1, "覆盖", "跨事项覆盖"), NF)],
    )
    .await?;
    let kept_a =
        item_req(&service, matter_manage(&ma.id), &ia.id, false).await?;
    assert_eq!(
        (kept_a.body.as_str(), kept_a.row_rev),
        ("A部门结论 NAM3_A", 1)
    );

    archive_ok(&service, &ma.id, ma.row_rev).await?;
    assert_eq!(verify_matter_id(&service, &ma.id).await?, None);
    assert_eq!(
        verify_matter_id(&service, &mb.id).await?,
        Some(mb.id.clone())
    );
    assert_eq!(
        service
            .list_active_matters()
            .await?
            .into_iter()
            .map(|m| m.id)
            .collect::<Vec<_>>(),
        vec![mb.id.clone()]
    );
    dialog_ids_eq(&service, matter_dialog(&ma.id), &[]).await?;
    dialog_ids_eq(&service, matter_dialog(&mb.id), &[&ib.id]).await?;

    drop(service);
    let reopened = open_service(&dir)?;
    assert_eq!(verify_matter_id(&reopened, &ma.id).await?, None);
    assert_eq!(
        verify_matter_id(&reopened, &mb.id).await?,
        Some(mb.id.clone())
    );
    item_gone(&reopened, matter_manage(&ma.id), &ia.id, false).await?;
    let ia_arch =
        item_req(&reopened, matter_manage(&ma.id), &ia.id, true).await?;
    assert_eq!(ia_arch.body, "A部门结论 NAM3_A");
    let ib_kept =
        item_req(&reopened, matter_manage(&mb.id), &ib.id, false).await?;
    assert_eq!(ib_kept.body, "B部门结论 NAM3_B");
    Ok(())
}

#[tokio::test]
async fn office_namesake_04_same_title_active_muted_and_archived_subject_visibility_matrix()
-> TestResult {
    let dir = ScratchDir::new("nam-04")?;
    let service = open_service(&dir)?;
    let cd = create_contact(&service, "旧联系人", None).await?;
    let cc = create_contact(&service, "现联系人", None).await?;

    let rows = seed_items(
        &service,
        &[
            self_row(NOTE, "跟进提醒", "SELF_ACTIVE NAM4"),
            self_row(NOTE, "跟进提醒", "SELF_MUTED NAM4"),
            scoped_row(&cc.id, None, NOTE, "跟进提醒", "CONTACT_ACTIVE NAM4"),
            scoped_row(&cd.id, None, NOTE, "跟进提醒", "CONTACT_ARCH NAM4"),
        ],
    )
    .await?;
    let (self_active, self_muted, contact_active, contact_arch) =
        (&rows[0], &rows[1], &rows[2], &rows[3]);

    set_status(&service, SELF_SCOPE, &self_muted.id, 1, MUTED).await?;
    archive_ok(&service, &cd.id, cd.row_rev).await?;

    dialog_ids_eq(
        &service,
        GLOBAL_DIALOG,
        &[&self_active.id, &contact_active.id],
    )
    .await?;

    let preview = preview_eq(
        &service,
        GLOBAL_DIALOG,
        &[
            (&self_active.id, 1),
            (&self_muted.id, 2),
            (&contact_active.id, 1),
            (&contact_arch.id, 1),
        ],
        &["valid", "unavailable", "valid", "unavailable"],
    )
    .await?;
    assert!(!preview.truncated_over_limit);

    manage_ids_eq(&service, SELF_SCOPE, false, false, &[&self_active.id])
        .await?;
    manage_ids_eq(
        &service,
        SELF_SCOPE,
        true,
        false,
        &[&self_active.id, &self_muted.id],
    )
    .await?;
    assert!(
        item_at(&service, SELF_SCOPE, &self_muted.id, false)
            .await?
            .is_some_and(|i| i.status == MUTED && i.row_rev == 2)
    );
    let d_scope = contact_manage(&cd.id);
    item_gone(&service, d_scope.clone(), &contact_arch.id, false).await?;
    let arch_item =
        item_req(&service, d_scope.clone(), &contact_arch.id, true).await?;
    assert_eq!((arch_item.status, arch_item.row_rev), (ACTIVE, 1));
    let dgen = service.current_query_generation();
    for (include_archived, want_present) in [(false, false), (true, true)] {
        assert!(matches!(
            service
                .get_manage_item_detail(
                    d_scope.clone(),
                    contact_arch.id.clone(),
                    include_archived,
                    dgen,
                )
                .await?,
            ScopedReadOutcome::Fresh { value, .. } if value.is_some() == want_present
        ));
    }

    let contacts = service.list_subjects(SubjectKind::Contact, true).await?;
    let cd_now =
        required(contacts.into_iter().find(|s| s.id == cd.id), "cd present")?;
    assert!(cd_now.archived);
    restore_ok(&service, &cd.id, cd_now.row_rev).await?;
    let want_all =
        sorted_owned(&[&self_active.id, &contact_active.id, &contact_arch.id]);
    assert_eq!(dialog_ids(&service, GLOBAL_DIALOG, "").await?, want_all);

    drop(service);
    let reopened = open_service(&dir)?;
    assert_eq!(dialog_ids(&reopened, GLOBAL_DIALOG, "").await?, want_all);
    Ok(())
}

#[tokio::test]
async fn office_namesake_05_same_title_rank_order_does_not_replace_id_and_rev_pinning()
-> TestResult {
    let dir = ScratchDir::new("nam-05")?;
    let service = open_service(&dir)?;
    let rows = seed_items(
        &service,
        &[
            self_row(FACT, "报价口径", "历史旧价 30万 NAM5_OLD"),
            self_row(FACT, "报价口径", "另一客户草稿 40万 NAM5_NEW"),
        ],
    )
    .await?;
    let (i_old, i_new) = (&rows[0], &rows[1]);

    let promoted = edit_item(
        &service,
        SELF_SCOPE,
        &i_old.id,
        1,
        FACT,
        "报价口径",
        "当前客户V_new价 42万 NAM5_CURRENT",
    )
    .await?;
    assert_eq!(promoted.row_rev, 2);

    let page =
        manage_page(&service, SELF_SCOPE, "报价口径", false, false).await?;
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

    let rev_sel: Vec<PreviewSelectionRef> = expected_rank
        .iter()
        .rev()
        .map(|s| sel(&s.id, s.row_rev))
        .collect();
    let want_ids: Vec<String> =
        rev_sel.iter().map(|s| s.item_id.clone()).collect();
    let res = preview_at(&service, GLOBAL_DIALOG, rev_sel).await?;
    assert_preview_kinds(&res, &["valid", "valid"]);
    let got_sel_ids: Vec<String> = res
        .items
        .iter()
        .filter_map(|s| match s {
            PreviewItemStatus::Valid(item) => Some(item.id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(got_sel_ids, want_ids);

    let mut extra = Vec::new();
    for n in 0..4 {
        extra.push(
            add_self_item(&service, NOTE, "附注", &format!("附注{n}")).await?,
        );
    }
    let many = vec![
        sel(&i_old.id, 2),
        sel(&i_new.id, 1),
        sel(&i_old.id, 2),
        sel(&extra[0].id, 1),
        sel(&extra[1].id, 1),
        sel(&extra[2].id, 1),
        sel(&extra[3].id, 1),
    ];
    let bounded = preview_at(&service, GLOBAL_DIALOG, many).await?;
    assert_eq!(bounded.items.len(), 5);
    assert!(bounded.truncated_over_limit);
    assert_preview_kinds(
        &bounded,
        &["valid", "valid", "valid", "valid", "valid"],
    );

    assert!(matches!(
        service
            .update_item(update_input(
                SELF_SCOPE,
                &i_old.id,
                1,
                FACT,
                "报价口径",
                "用过期rev覆盖"
            ))
            .await,
        Err(MemoryError::Conflict {
            expected_rev: 1,
            current_rev: 2
        })
    ));
    let new_kept = item_req(&service, SELF_SCOPE, &i_new.id, false).await?;
    assert_eq!(
        (new_kept.body.as_str(), new_kept.row_rev),
        ("另一客户草稿 40万 NAM5_NEW", 1)
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// 5. 跨项目隔离 (M-PRJ 类，项目 = matter 作用域)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn office_project_iso_01_matter_candidates_search_and_preview_never_cross_project()
-> TestResult {
    let dir = ScratchDir::new("prj-01")?;
    let service = open_service(&dir)?;
    let ma = create_matter(&service, "星港并购A").await?;
    let mb = create_matter(&service, "长风增资B").await?;
    let ca = "PRJ_A_CANARY_8841";
    let cb = "PRJ_B_CANARY_8842";
    let cg = "PRJ_G_CANARY_8843";

    let rows = seed_items(
        &service,
        &[
            matter_row(&ma.id, FACT, "星港底价", &format!("底价 8亿 {ca}")),
            matter_row(
                &mb.id,
                FACT,
                "长风对赌线",
                &format!("对赌线 12亿 {cb}"),
            ),
            self_row(PREF, "全局汇报格式", &format!("Markdown表格 {cg}")),
        ],
    )
    .await?;
    let (ia, ib, ig) = (&rows[0], &rows[1], &rows[2]);

    let page_a = dialog_page(&service, matter_dialog(&ma.id), "").await?;
    assert_eq!(page_a.items.len(), 1);
    for s in &page_a.items {
        assert!(s.body_preview.contains(ca));
        assert!(!s.body_preview.contains(cb) && !s.body_preview.contains(cg));
    }
    assert_no_canary_in_previews(&service, matter_dialog(&ma.id), cb).await?;
    assert_no_canary_in_previews(&service, matter_dialog(&ma.id), cg).await?;

    for query in [cb, "长风", "Markdown"] {
        search_ids_eq(&service, matter_dialog(&ma.id), query, &[]).await?;
    }
    search_ids_eq(&service, matter_dialog(&ma.id), "星港底价", &[&ia.id])
        .await?;

    dialog_ids_eq(&service, GLOBAL_DIALOG, &[&ig.id]).await?;
    dialog_ids_eq(&service, matter_and_global(&ma.id), &[&ia.id, &ig.id])
        .await?;

    preview_eq(
        &service,
        matter_dialog(&ma.id),
        &[(&ia.id, 1), (&ib.id, 1), (&ig.id, 1)],
        &["valid", "unavailable", "unavailable"],
    )
    .await?;
    preview_eq(
        &service,
        matter_dialog(&mb.id),
        &[(&ib.id, 1), (&ia.id, 1)],
        &["valid", "unavailable"],
    )
    .await?;

    drop(service);
    let reopened = open_service(&dir)?;
    dialog_ids_eq(&reopened, matter_dialog(&ma.id), &[&ia.id]).await?;
    dialog_ids_eq(&reopened, matter_dialog(&mb.id), &[&ib.id]).await?;
    dialog_ids_eq(&reopened, GLOBAL_DIALOG, &[&ig.id]).await?;
    Ok(())
}

#[tokio::test]
async fn office_project_iso_02_switching_project_binding_invalidates_old_query_generation()
-> TestResult {
    let dir = ScratchDir::new("prj-02")?;
    let service = open_service(&dir)?;
    let ma = create_matter(&service, "Alpha项目").await?;
    let mb = create_matter(&service, "Beta项目").await?;
    let rows = seed_items(
        &service,
        &[
            matter_row(&ma.id, FACT, "甲事项", "ALPHA_SECRET_001"),
            matter_row(&mb.id, FACT, "乙事项", "BETA_SECRET_002"),
        ],
    )
    .await?;
    let (ia, ib) = (&rows[0], &rows[1]);

    let gen_a = service.current_query_generation();
    dialog_ids_eq(&service, matter_dialog(&ma.id), &[&ia.id]).await?;
    preview_eq(&service, matter_dialog(&ma.id), &[(&ia.id, 1)], &["valid"])
        .await?;

    let gen_b = service.invalidate_queries();
    assert!(gen_b > gen_a);

    stale_list(&service, matter_dialog(&ma.id), gen_a, Some(gen_b)).await?;
    stale_get(&service, matter_manage(&ma.id), &ia.id, gen_a, Some(gen_b))
        .await?;
    stale_preview(&service, matter_dialog(&ma.id), &[(&ia.id, 1)], gen_a)
        .await?;

    dialog_ids_eq(&service, matter_dialog(&mb.id), &[&ib.id]).await?;
    let bgen = service.current_query_generation();
    let bpage = dialog_page(&service, matter_dialog(&mb.id), "").await?;
    assert_eq!(bpage.items.len(), 1);
    for s in &bpage.items {
        assert!(!s.body_preview.contains("ALPHA_SECRET_001"));
    }
    assert_no_canary_in_previews(
        &service,
        matter_dialog(&mb.id),
        "ALPHA_SECRET_001",
    )
    .await?;
    preview_eq(
        &service,
        matter_dialog(&mb.id),
        &[(&ia.id, 1), (&ib.id, 1)],
        &["unavailable", "valid"],
    )
    .await?;

    let gen_g = service.invalidate_queries();
    assert!(gen_g > bgen);
    dialog_ids_eq(&service, GLOBAL_DIALOG, &[]).await?;
    stale_preview(&service, matter_dialog(&mb.id), &[(&ib.id, 1)], bgen)
        .await?;
    Ok(())
}

#[tokio::test]
async fn office_project_iso_03_cross_project_manage_mutations_rejected_by_scope_and_persist_after_reopen()
-> TestResult {
    let dir = ScratchDir::new("prj-03")?;
    let service = open_service(&dir)?;
    let ma = create_matter(&service, "项目甲").await?;
    let mb = create_matter(&service, "项目乙").await?;
    let ia =
        add_matter_item(&service, &ma.id, FACT, "甲保密条款", "PRJ3_IA_BODY")
            .await?;
    edit_item(
        &service,
        matter_manage(&ma.id),
        &ia.id,
        1,
        FACT,
        "甲保密条款",
        "PRJ3_IA_BODY_V2",
    )
    .await?;
    let ib =
        add_matter_item(&service, &mb.id, FACT, "乙保密条款", "PRJ3_IB_BODY")
            .await?;

    let gen_before = service.current_query_generation();
    let scope_b = matter_manage(&mb.id);
    writes_fail(
        &service,
        scope_b.clone(),
        &ia.id,
        &[
            (w_upd(2, "乙项目改名", "跨项目篡改失败"), NF),
            (w_stat(2, MUTED), NF),
            (w_fgt(2, false), NF),
            (w_hist(true), NF),
            (w_usg(true), NF),
        ],
    )
    .await?;
    assert_eq!(
        service.current_query_generation(),
        gen_before,
        "rejected cross-project writes must not bump query_generation"
    );

    drop(service);
    let reopened = open_service(&dir)?;
    let ia_kept =
        item_req(&reopened, matter_manage(&ma.id), &ia.id, false).await?;
    assert_eq!((ia_kept.row_rev, ia_kept.status), (2, ACTIVE));
    assert_eq!(ia_kept.body, "PRJ3_IA_BODY_V2");
    assert_eq!(
        history_of(&reopened, matter_manage(&ma.id), &ia.id, false)
            .await?
            .len(),
        1
    );
    item_gone(&reopened, scope_b, &ia.id, true).await?;
    let ib_kept =
        item_req(&reopened, matter_manage(&mb.id), &ib.id, false).await?;
    assert_eq!(
        (ib_kept.row_rev, ib_kept.body.as_str()),
        (1, "PRJ3_IB_BODY")
    );
    Ok(())
}

#[tokio::test]
async fn office_project_iso_04_contact_in_matter_vs_contact_global_vs_self_global_scope_matrix()
-> TestResult {
    let dir = ScratchDir::new("prj-04")?;
    let service = open_service(&dir)?;
    let ma = create_matter(&service, "M项目").await?;
    let mb = create_matter(&service, "N项目").await?;
    let c = create_contact(&service, "赵敏", None).await?;

    let rows = seed_items(
        &service,
        &[
            self_row(PREF, "通用", "SELF_G"),
            scoped_row(&c.id, None, PREF, "全局联系人", "C_G"),
            scoped_row(&c.id, Some(&ma.id), PREF, "M项目联系人", "C_IN_M"),
            scoped_row(&c.id, Some(&mb.id), PREF, "N项目联系人", "C_IN_N"),
            matter_row(&ma.id, FACT, "M事项事实", "M_A"),
        ],
    )
    .await?;
    let (self_g, c_g, c_a, c_b, m_a) =
        (&rows[0], &rows[1], &rows[2], &rows[3], &rows[4]);

    let manage_cases: Vec<(ManageScope, Vec<&str>)> = vec![
        (SELF_SCOPE, vec![self_g.id.as_str()]),
        (contact_manage(&c.id), vec![c_g.id.as_str()]),
        (contact_in_matter(&c.id, &ma.id), vec![c_a.id.as_str()]),
        (contact_in_matter(&c.id, &mb.id), vec![c_b.id.as_str()]),
        (matter_manage(&ma.id), vec![m_a.id.as_str()]),
        (contact_in_matter(&ma.id, &ma.id), vec![]),
    ];
    for (mscope, expected) in manage_cases {
        assert_eq!(
            manage_ids(&service, mscope.clone(), false, false).await?,
            sorted_owned(&expected),
            "manage scope mismatch"
        );
        for other_id in [&c_a.id, &c_b.id, &c_g.id] {
            let expected_present = expected.contains(&other_id.as_str());
            assert_eq!(
                item_at(&service, mscope.clone(), other_id, false)
                    .await?
                    .is_some(),
                expected_present,
                "cross-scope get_item must follow exact ManageScope"
            );
        }
    }

    let dialog_cases: Vec<(DialogueScope, Vec<&str>)> = vec![
        (GLOBAL_DIALOG, vec![self_g.id.as_str(), c_g.id.as_str()]),
        (
            matter_dialog(&ma.id),
            vec![c_a.id.as_str(), m_a.id.as_str()],
        ),
        (
            matter_and_global(&ma.id),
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
            dialog_ids(&service, dscope, "").await?,
            sorted_owned(&expected),
            "dialogue scope mismatch"
        );
    }

    preview_eq(
        &service,
        GLOBAL_DIALOG,
        &[(&c_a.id, 1), (&c_g.id, 1)],
        &["unavailable", "valid"],
    )
    .await?;
    preview_eq(
        &service,
        matter_dialog(&mb.id),
        &[(&c_a.id, 1), (&c_b.id, 1)],
        &["unavailable", "valid"],
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn office_project_iso_05_cross_scope_usage_reservation_and_delivery_epoch_isolation()
-> TestResult {
    let dir = ScratchDir::new("prj-05")?;
    let service = open_service(&dir)?;
    let ma = create_matter(&service, "华东交付").await?;
    let mb = create_matter(&service, "华南交付").await?;
    let rows = seed_items(
        &service,
        &[
            matter_row(&ma.id, FACT, "交付里程碑", "华东里程碑 M1"),
            matter_row(&mb.id, FACT, "交付里程碑", "华南里程碑 M2"),
            self_row(PREF, "汇报语言", "中文简体"),
        ],
    )
    .await?;
    let (ia, ib, ig) = (&rows[0], &rows[1], &rows[2]);

    reserve_fail(
        &service,
        matter_dialog(&ma.id),
        "turn-prj5-cross",
        "sess-prj5",
        vec![confirmed(&ia.id, ia), confirmed(&ib.id, ib)],
        NF,
    )
    .await?;
    usage_empty(&service, matter_manage(&ma.id), &ia.id).await?;
    usage_empty(&service, matter_manage(&mb.id), &ib.id).await?;

    reserve_fail(
        &service,
        matter_dialog(&ma.id),
        "turn-prj5-empty",
        "sess-prj5",
        Vec::new(),
        VLD,
    )
    .await?;

    let epoch_before_reserve = service.current_mutation_epoch();
    let batch = reserve_ok(
        &service,
        matter_and_global(&ma.id),
        "turn-prj5-ok",
        "sess-prj5",
        vec![confirmed(&ia.id, ia), confirmed(&ig.id, ig)],
    )
    .await?;
    assert_eq!(batch.items.len(), 2);
    assert_eq!(batch.mutation_epoch, epoch_before_reserve);
    assert_eq!(service.current_mutation_epoch(), epoch_before_reserve);
    preview_eq(
        &service,
        matter_dialog(&mb.id),
        &[(&ia.id, 1)],
        &["unavailable"],
    )
    .await?;

    assert_eq!(
        settle_count(
            &service,
            vec![ia.id.clone()],
            "turn-prj5-ok",
            "sess-prj5",
            MemoryUsageOutcome::Answered,
        )
        .await?,
        1
    );
    assert_eq!(
        settle_count(
            &service,
            vec![ib.id.clone()],
            "turn-prj5-ok",
            "sess-prj5",
            MemoryUsageOutcome::Answered,
        )
        .await?,
        0
    );
    assert_eq!(service.current_mutation_epoch(), epoch_before_reserve);
    usage_empty(&service, matter_manage(&mb.id), &ib.id).await?;
    let ia_usage = usage_of(&service, matter_manage(&ma.id), &ia.id).await?;
    assert_eq!(ia_usage.len(), 1);
    assert_eq!(ia_usage[0].outcome, MemoryUsageOutcome::Answered);

    let gate_before =
        service.with_delivery_gate(batch.mutation_epoch, || Ok::<u8, u8>(7));
    assert!(matches!(gate_before, Ok(Ok(7))));
    add_matter_item(&service, &mb.id, NOTE, "B新增备注", "B项目变更").await?;
    assert!(service.current_mutation_epoch() > batch.mutation_epoch);
    assert_gate_stale(&service, batch.mutation_epoch);
    Ok(())
}
