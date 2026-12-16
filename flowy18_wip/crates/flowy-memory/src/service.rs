//! Scoped background-serialized local memory service facade for UI/Studio/App callers.
//!
//! Owns a single dedicated OS worker thread holding `MemoryStore` so callers never
//! touch `rusqlite::Connection`, never execute unscoped reads, and never hold
//! database locks on the GPUI main thread or across `.await`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};

use tokio::sync::oneshot;

use crate::store::MemoryStore;
use crate::{
    CleanupReport, CreateItemInput, CreateSubjectInput, DialogueCandidateQuery,
    DialoguePreviewResolution, DialogueScope, ForgetItemInput, ForgetOutcome,
    MEMORY_DB_FILENAME, ManageItemDetail, ManageItemQuery, ManageScope,
    MemoryError, MemoryHistoryEntry, MemoryItem, MemoryItemPage, MemoryResult,
    MemorySubject, MemoryUsageOutcome, MemoryUsageRecord, PreviewSelectionRef,
    ReserveUsageInput, ReservedUsageBatch, SetItemStatusInput,
    SettleUsageInput, SubjectKind, UpdateItemInput, UpdateSubjectInput,
};

/// Result of a generation-checked scoped read operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScopedReadOutcome<T> {
    /// Query completed while `generation` was still current.
    Fresh { generation: u64, value: T },
    /// Query was superseded by a newer search, scope switch, mutation, or reset.
    Stale {
        requested_generation: u64,
        current_generation: u64,
    },
}

type WorkerJob = Box<dyn FnOnce(&mut MemoryStore) + Send + 'static>;

#[derive(Debug)]
struct GateState {
    in_flight_writes: usize,
    mutation_epoch: u64,
}

struct MutationGateGuard {
    gate: Arc<Mutex<GateState>>,
}

impl MutationGateGuard {
    fn enter(gate: &Arc<Mutex<GateState>>) -> Self {
        let mut guard = gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.in_flight_writes = guard.in_flight_writes.saturating_add(1);
        guard.mutation_epoch = guard.mutation_epoch.wrapping_add(1).max(1);
        drop(guard);
        Self {
            gate: Arc::clone(gate),
        }
    }
}

impl Drop for MutationGateGuard {
    fn drop(&mut self) {
        let mut guard = self
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.in_flight_writes = guard.in_flight_writes.saturating_sub(1);
    }
}

struct MemoryServiceInner {
    db_path: PathBuf,
    query_generation: Arc<AtomicU64>,
    gate: Arc<Mutex<GateState>>,
    tx: Mutex<Option<mpsc::Sender<WorkerJob>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for MemoryServiceInner {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.tx.lock() {
            let _ = guard.take();
        }
        if let Ok(mut handle_guard) = self.worker.lock()
            && let Some(handle) = handle_guard.take()
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

/// Thread-safe handle to the background-serialized local memory worker.
#[derive(Clone)]
pub struct MemoryService {
    inner: Arc<MemoryServiceInner>,
}

impl fmt::Debug for MemoryService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryService")
            .field("db_path", &self.inner.db_path)
            .field("query_generation", &self.current_query_generation())
            .finish_non_exhaustive()
    }
}

impl MemoryService {
    /// Returns `<data_root>/memory.sqlite`.
    #[must_use]
    pub fn default_db_path(data_root: &Path) -> PathBuf {
        data_root.join(MEMORY_DB_FILENAME)
    }

    /// Opens `memory.sqlite` on a dedicated background worker thread.
    pub fn open(db_path: impl AsRef<Path>) -> MemoryResult<Self> {
        let requested_path = db_path.as_ref().to_path_buf();
        let (tx, rx) = mpsc::channel::<WorkerJob>();
        let (init_tx, init_rx) = mpsc::channel::<MemoryResult<PathBuf>>();

        let worker = thread::Builder::new()
            .name("flowy-memory-store".to_owned())
            .spawn(move || {
                let mut store = match MemoryStore::open(&requested_path) {
                    Ok(opened) => {
                        let canonical = opened.db_path().to_path_buf();
                        let _ = init_tx.send(Ok(canonical));
                        opened
                    }
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };
                while let Ok(job) = rx.recv() {
                    job(&mut store);
                }
            })
            .map_err(MemoryError::Io)?;

        match init_rx.recv() {
            Ok(Ok(canonical_path)) => Ok(Self {
                inner: Arc::new(MemoryServiceInner {
                    db_path: canonical_path,
                    query_generation: Arc::new(AtomicU64::new(1)),
                    gate: Arc::new(Mutex::new(GateState {
                        in_flight_writes: 0,
                        mutation_epoch: 1,
                    })),
                    tx: Mutex::new(Some(tx)),
                    worker: Mutex::new(Some(worker)),
                }),
            }),
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                let _ = worker.join();
                Err(MemoryError::ServiceClosed)
            }
        }
    }

    /// Returns the canonical path of the opened local memory database.
    #[must_use]
    pub fn db_path(&self) -> &Path {
        &self.inner.db_path
    }

    /// Returns the current monotonic query generation.
    #[must_use]
    pub fn current_query_generation(&self) -> u64 {
        self.inner.query_generation.load(Ordering::Acquire)
    }

    /// Invalidates all in-flight scoped queries and returns the new generation.
    pub fn invalidate_queries(&self) -> u64 {
        self.inner
            .query_generation
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1)
    }

    async fn dispatch<T, F>(&self, op: F) -> MemoryResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut MemoryStore) -> MemoryResult<T> + Send + 'static,
    {
        let (reply_tx, reply_rx) = oneshot::channel();
        let job: WorkerJob = Box::new(move |store| {
            let _ = reply_tx.send(op(store));
        });
        let send_res = {
            let guard = self
                .inner
                .tx
                .lock()
                .map_err(|_| MemoryError::ServiceClosed)?;
            guard.as_ref().ok_or(MemoryError::ServiceClosed).and_then(
                |sender| {
                    sender.send(job).map_err(|_| MemoryError::ServiceClosed)
                },
            )
        };
        send_res?;
        reply_rx.await.map_err(|_| MemoryError::ServiceClosed)?
    }

    async fn dispatch_scoped_read<T, F>(
        &self,
        generation: u64,
        op: F,
    ) -> MemoryResult<ScopedReadOutcome<T>>
    where
        T: Send + 'static,
        F: FnOnce(&MemoryStore) -> MemoryResult<T> + Send + 'static,
    {
        let current = self.current_query_generation();
        if generation != current {
            return Ok(ScopedReadOutcome::Stale {
                requested_generation: generation,
                current_generation: current,
            });
        }
        let query_generation = Arc::clone(&self.inner.query_generation);
        let outcome = self
            .dispatch(move |store| {
                let before = query_generation.load(Ordering::Acquire);
                if generation != before {
                    return Ok(ScopedReadOutcome::Stale {
                        requested_generation: generation,
                        current_generation: before,
                    });
                }
                let value = op(store)?;
                let after = query_generation.load(Ordering::Acquire);
                if generation != after {
                    return Ok(ScopedReadOutcome::Stale {
                        requested_generation: generation,
                        current_generation: after,
                    });
                }
                Ok(ScopedReadOutcome::Fresh { generation, value })
            })
            .await?;

        if matches!(outcome, ScopedReadOutcome::Fresh { .. }) {
            let after_await = self.current_query_generation();
            if generation != after_await {
                return Ok(ScopedReadOutcome::Stale {
                    requested_generation: generation,
                    current_generation: after_await,
                });
            }
        }
        Ok(outcome)
    }

    /// Returns the current monotonic mutation epoch (bumped on every item/subject write,
    /// NEVER on search invalidation or `settle_memory_usage`).
    #[must_use]
    pub fn current_mutation_epoch(&self) -> u64 {
        self.inner
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mutation_epoch
    }

    /// Synchronously checks that no item/subject write is in flight and that
    /// `mutation_epoch` still equals `expected_mutation_epoch`, running `on_valid`
    /// while holding the short gate mutex (never hold across `.await` or network I/O).
    #[expect(
        clippy::significant_drop_tightening,
        reason = "gate mutex must stay held across on_valid so no concurrent mutation can start before permit consumption"
    )]
    pub fn with_delivery_gate<R, E>(
        &self,
        expected_mutation_epoch: u64,
        on_valid: impl FnOnce() -> Result<R, E>,
    ) -> Result<Result<R, E>, MemoryError> {
        let guard = self
            .inner
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.in_flight_writes != 0
            || guard.mutation_epoch != expected_mutation_epoch
        {
            return Err(MemoryError::Conflict {
                expected_rev: i64::try_from(expected_mutation_epoch)
                    .unwrap_or(i64::MAX),
                current_rev: i64::try_from(guard.mutation_epoch)
                    .unwrap_or(i64::MAX),
            });
        }
        Ok(on_valid())
    }

    async fn dispatch_mutation<T, F>(&self, op: F) -> MemoryResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut MemoryStore) -> MemoryResult<T> + Send + 'static,
    {
        let gate_guard = MutationGateGuard::enter(&self.inner.gate);
        let query_generation = Arc::clone(&self.inner.query_generation);
        self.dispatch(move |store| {
            let _guard = gate_guard;
            let result = op(store)?;
            query_generation.fetch_add(1, Ordering::AcqRel);
            Ok(result)
        })
        .await
    }

    pub async fn cleanup_status(&self) -> MemoryResult<CleanupReport> {
        self.dispatch(|store| store.cleanup_status()).await
    }

    pub async fn retry_cleanup(&self) -> MemoryResult<CleanupReport> {
        self.dispatch(MemoryStore::retry_cleanup).await
    }

    pub async fn list_subjects(
        &self,
        kind: SubjectKind,
        include_archived: bool,
    ) -> MemoryResult<Vec<MemorySubject>> {
        self.dispatch(move |store| store.list_subjects(kind, include_archived))
            .await
    }

    pub async fn list_active_matters(
        &self,
    ) -> MemoryResult<Vec<MemorySubject>> {
        self.list_subjects(SubjectKind::Matter, false).await
    }

    pub async fn verify_active_matter(
        &self,
        matter_id: String,
    ) -> MemoryResult<Option<MemorySubject>> {
        self.dispatch(move |store| {
            let subject = store.get_subject(&matter_id, false)?;
            Ok(
                subject
                    .filter(|s| s.kind == SubjectKind::Matter && !s.archived),
            )
        })
        .await
    }

    pub async fn create_subject(
        &self,
        input: CreateSubjectInput,
    ) -> MemoryResult<MemorySubject> {
        self.dispatch_mutation(move |store| store.create_subject(input))
            .await
    }

    pub async fn update_subject(
        &self,
        input: UpdateSubjectInput,
    ) -> MemoryResult<MemorySubject> {
        self.dispatch_mutation(move |store| store.update_subject(input))
            .await
    }

    pub async fn archive_subject(
        &self,
        subject_id: String,
        expected_rev: i64,
    ) -> MemoryResult<MemorySubject> {
        self.dispatch_mutation(move |store| {
            store.archive_subject(&subject_id, expected_rev)
        })
        .await
    }

    pub async fn restore_subject(
        &self,
        subject_id: String,
        expected_rev: i64,
    ) -> MemoryResult<MemorySubject> {
        self.dispatch_mutation(move |store| {
            store.restore_subject(&subject_id, expected_rev)
        })
        .await
    }

    pub async fn list_manage_items(
        &self,
        query: ManageItemQuery,
        generation: u64,
    ) -> MemoryResult<ScopedReadOutcome<MemoryItemPage>> {
        self.dispatch_scoped_read(generation, move |store| {
            store.list_items(&query)
        })
        .await
    }

    pub async fn get_manage_item(
        &self,
        scope: ManageScope,
        item_id: String,
        include_archived: bool,
        generation: u64,
    ) -> MemoryResult<ScopedReadOutcome<Option<MemoryItem>>> {
        self.dispatch_scoped_read(generation, move |store| {
            store.get_item(&scope, &item_id, include_archived)
        })
        .await
    }

    pub async fn get_manage_item_detail(
        &self,
        scope: ManageScope,
        item_id: String,
        include_archived: bool,
        generation: u64,
    ) -> MemoryResult<ScopedReadOutcome<Option<ManageItemDetail>>> {
        self.dispatch_scoped_read(generation, move |store| {
            store.get_item_detail(&scope, &item_id, include_archived)
        })
        .await
    }

    pub async fn list_manage_item_history(
        &self,
        scope: ManageScope,
        item_id: String,
        include_archived: bool,
        generation: u64,
    ) -> MemoryResult<ScopedReadOutcome<Vec<MemoryHistoryEntry>>> {
        self.dispatch_scoped_read(generation, move |store| {
            store.list_item_history(&scope, &item_id, include_archived)
        })
        .await
    }

    pub async fn create_item(
        &self,
        input: CreateItemInput,
    ) -> MemoryResult<MemoryItem> {
        self.dispatch_mutation(move |store| store.create_item(input))
            .await
    }

    pub async fn create_item_with_excerpt(
        &self,
        input: CreateItemInput,
        source_excerpt: Option<String>,
    ) -> MemoryResult<MemoryItem> {
        self.dispatch_mutation(move |store| {
            store.create_item_with_excerpt(input, source_excerpt)
        })
        .await
    }

    pub async fn update_item(
        &self,
        input: UpdateItemInput,
    ) -> MemoryResult<MemoryItem> {
        self.dispatch_mutation(move |store| store.update_item(input))
            .await
    }

    pub async fn set_item_status(
        &self,
        input: SetItemStatusInput,
    ) -> MemoryResult<MemoryItem> {
        self.dispatch_mutation(move |store| store.set_item_status(input))
            .await
    }

    pub async fn forget_item(
        &self,
        input: ForgetItemInput,
    ) -> MemoryResult<ForgetOutcome> {
        self.dispatch_mutation(move |store| store.forget_item(input))
            .await
    }

    pub async fn list_dialogue_candidates(
        &self,
        query: DialogueCandidateQuery,
        generation: u64,
    ) -> MemoryResult<ScopedReadOutcome<MemoryItemPage>> {
        self.dispatch_scoped_read(generation, move |store| {
            store.list_dialogue_candidates(&query)
        })
        .await
    }

    pub async fn resolve_dialogue_preview(
        &self,
        scope: DialogueScope,
        selections: Vec<PreviewSelectionRef>,
        generation: u64,
    ) -> MemoryResult<ScopedReadOutcome<DialoguePreviewResolution>> {
        self.dispatch_scoped_read(generation, move |store| {
            store.resolve_dialogue_preview(&scope, &selections)
        })
        .await
    }

    pub async fn list_manage_item_usage(
        &self,
        scope: ManageScope,
        item_id: String,
        include_archived: bool,
        generation: u64,
    ) -> MemoryResult<ScopedReadOutcome<Vec<MemoryUsageRecord>>> {
        self.dispatch_scoped_read(generation, move |store| {
            store.list_item_usage(&scope, &item_id, include_archived)
        })
        .await
    }

    /// Atomically verifies a confirmed batch, writes `unknown` usage rows, and returns
    /// the verified items paired with the `mutation_epoch` active during the reservation.
    /// Does NOT bump `mutation_epoch` itself.
    pub async fn reserve_memory_usage(
        &self,
        input: ReserveUsageInput,
    ) -> MemoryResult<ReservedUsageBatch> {
        let gate = Arc::clone(&self.inner.gate);
        let turn_id = input.turn_id.clone();
        let session_id = input.session_id.clone();
        let item_ids: Vec<String> =
            input.items.iter().map(|i| i.item_id.clone()).collect();
        self.dispatch(move |store| {
            let epoch_before = {
                let guard = gate
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if guard.in_flight_writes != 0 {
                    return Err(MemoryError::Conflict {
                        expected_rev: i64::try_from(guard.mutation_epoch)
                            .unwrap_or(i64::MAX),
                        current_rev: i64::try_from(guard.mutation_epoch)
                            .unwrap_or(i64::MAX),
                    });
                }
                guard.mutation_epoch
            };
            let items = store.reserve_memory_usage(input)?;
            let still_clean = {
                let guard = gate
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.in_flight_writes == 0
                    && guard.mutation_epoch == epoch_before
            };
            if !still_clean {
                let _ = store.settle_memory_usage(SettleUsageInput {
                    item_ids,
                    turn_id,
                    session_id,
                    outcome: MemoryUsageOutcome::NotSent,
                });
                return Err(MemoryError::Conflict {
                    expected_rev: i64::try_from(epoch_before)
                        .unwrap_or(i64::MAX),
                    current_rev: i64::try_from(
                        gate.lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .mutation_epoch,
                    )
                    .unwrap_or(i64::MAX),
                });
            }
            Ok(ReservedUsageBatch {
                turn_id,
                session_id,
                mutation_epoch: epoch_before,
                items,
            })
        })
        .await
    }

    /// Conditionally updates `unknown` rows to `not_sent` / `rejected` / `answered`.
    /// Uses `dispatch` (NOT `dispatch_mutation`) so settling never bumps `mutation_epoch`.
    pub async fn settle_memory_usage(
        &self,
        input: SettleUsageInput,
    ) -> MemoryResult<usize> {
        self.dispatch(move |store| store.settle_memory_usage(input))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn scratch_db(tag: &str) -> (PathBuf, PathBuf) {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flowy-agent-memory-test-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = flowy_core::fs::remove_dir_all(&dir);
        flowy_core::fs::create_dir_all(&dir).expect("create temp dir");
        let db = MemoryService::default_db_path(&dir);
        (dir, db)
    }

    #[tokio::test]
    async fn memory_service_scoped_lifecycle_stale_generation_and_preview() {
        let (dir, db_path) = scratch_db("lifecycle");
        let service = MemoryService::open(&db_path).expect("open service");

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
                name: "星辰二期".to_owned(),
                contact_org: None,
            })
            .await
            .expect("create matter B");

        assert_eq!(
            service
                .verify_active_matter(matter_a.id.clone())
                .await
                .expect("verify active")
                .map(|s| s.id),
            Some(matter_a.id.clone())
        );

        let item = service
            .create_item(CreateItemInput {
                subject_id: matter_a.id.clone(),
                matter_id: Some(matter_a.id.clone()),
                category: MemoryCategory::Fact,
                title: "含税报价".to_owned(),
                body: "32万".to_owned(),
            })
            .await
            .expect("create item");

        // Stale query generation is immediately dropped without returning stale rows.
        let old_gen = service.current_query_generation();
        let new_gen = service.invalidate_queries();
        assert!(new_gen > old_gen);
        let stale = service
            .list_dialogue_candidates(
                DialogueCandidateQuery {
                    scope: DialogueScope::Matter {
                        matter_id: matter_a.id.clone(),
                    },
                    search_query: String::new(),
                    page: PageRequest::default(),
                },
                old_gen,
            )
            .await
            .expect("stale read returns Ok(Stale)");
        assert_eq!(
            stale,
            ScopedReadOutcome::Stale {
                requested_generation: old_gen,
                current_generation: new_gen,
            }
        );

        // Fresh dialogue query returns Matter A item only for Matter A, never Matter B or Global.
        let fresh_a = service
            .list_dialogue_candidates(
                DialogueCandidateQuery {
                    scope: DialogueScope::Matter {
                        matter_id: matter_a.id.clone(),
                    },
                    search_query: "32".to_owned(),
                    page: PageRequest::default(),
                },
                new_gen,
            )
            .await
            .expect("fresh read A");
        match fresh_a {
            ScopedReadOutcome::Fresh { generation, value } => {
                assert_eq!(generation, new_gen);
                assert_eq!(value.items.len(), 1);
                assert_eq!(value.items[0].id, item.id);
            }
            ScopedReadOutcome::Stale { .. } => panic!("expected fresh result"),
        }

        let fresh_b = service
            .list_dialogue_candidates(
                DialogueCandidateQuery {
                    scope: DialogueScope::Matter {
                        matter_id: matter_b.id.clone(),
                    },
                    search_query: String::new(),
                    page: PageRequest::default(),
                },
                new_gen,
            )
            .await
            .expect("fresh read B");
        match fresh_b {
            ScopedReadOutcome::Fresh { value, .. } => {
                assert_eq!(value.items, Vec::new());
            }
            ScopedReadOutcome::Stale { .. } => panic!("expected fresh result"),
        }

        // Preview resolution validates scope, rev, update detection, and unavailable isolation.
        let preview_ok = service
            .resolve_dialogue_preview(
                DialogueScope::MatterAndGlobal {
                    matter_id: matter_a.id.clone(),
                },
                vec![PreviewSelectionRef {
                    item_id: item.id.clone(),
                    expected_rev: 1,
                }],
                new_gen,
            )
            .await
            .expect("resolve preview");
        match preview_ok {
            ScopedReadOutcome::Fresh { value, .. } => {
                assert!(!value.truncated_over_limit);
                assert_eq!(value.items.len(), 1);
                assert!(matches!(
                    &value.items[0],
                    PreviewItemStatus::Valid(it) if it.body == "32万"
                ));
            }
            ScopedReadOutcome::Stale { .. } => panic!("expected fresh"),
        }

        // Cross-matter preview must report Unavailable (zero leak of title/body/rev).
        let preview_cross = service
            .resolve_dialogue_preview(
                DialogueScope::MatterAndGlobal {
                    matter_id: matter_b.id.clone(),
                },
                vec![PreviewSelectionRef {
                    item_id: item.id.clone(),
                    expected_rev: 1,
                }],
                new_gen,
            )
            .await
            .expect("cross preview");
        match preview_cross {
            ScopedReadOutcome::Fresh { value, .. } => {
                assert_eq!(
                    value.items,
                    vec![PreviewItemStatus::Unavailable {
                        item_id: item.id.clone(),
                    }]
                );
            }
            ScopedReadOutcome::Stale { .. } => panic!("expected fresh"),
        }

        // Mutation automatically bumps query generation and triggers Updated status for stale preview rev.
        let updated = service
            .update_item(UpdateItemInput {
                scope: ManageScope::Matter {
                    matter_id: matter_a.id.clone(),
                },
                item_id: item.id.clone(),
                expected_rev: 1,
                category: MemoryCategory::Fact,
                title: "含税报价".to_owned(),
                body: "33万".to_owned(),
            })
            .await
            .expect("update item");
        assert_eq!(updated.row_rev, 2);
        let gen_after_edit = service.current_query_generation();
        assert!(gen_after_edit > new_gen);

        let preview_stale_rev = service
            .resolve_dialogue_preview(
                DialogueScope::MatterAndGlobal {
                    matter_id: matter_a.id.clone(),
                },
                vec![PreviewSelectionRef {
                    item_id: item.id.clone(),
                    expected_rev: 1,
                }],
                gen_after_edit,
            )
            .await
            .expect("stale rev preview");
        match preview_stale_rev {
            ScopedReadOutcome::Fresh { value, .. } => {
                assert_eq!(
                    value.items,
                    vec![PreviewItemStatus::Updated {
                        item_id: item.id.clone(),
                        current_rev: 2,
                    }]
                );
            }
            ScopedReadOutcome::Stale { .. } => panic!("expected fresh"),
        }

        // Management detail & history via MemoryService worker (fresh + stale).
        let detail_fresh = service
            .get_manage_item(
                ManageScope::Matter {
                    matter_id: matter_a.id.clone(),
                },
                item.id.clone(),
                false,
                gen_after_edit,
            )
            .await
            .expect("get manage item");
        assert!(matches!(
            detail_fresh,
            ScopedReadOutcome::Fresh { value: Some(ref it), .. } if it.body == "33万"
        ));
        let history_fresh = service
            .list_manage_item_history(
                ManageScope::Matter {
                    matter_id: matter_a.id.clone(),
                },
                item.id.clone(),
                false,
                gen_after_edit,
            )
            .await
            .expect("list manage history");
        match history_fresh {
            ScopedReadOutcome::Fresh { value, .. } => {
                assert_eq!(value.len(), 1);
                assert_eq!(value[0].prev_body, "32万");
            }
            ScopedReadOutcome::Stale { .. } => panic!("expected fresh history"),
        }

        // Forget commits and completes cleanup cleanly.
        let outcome = service
            .forget_item(ForgetItemInput {
                scope: ManageScope::Matter {
                    matter_id: matter_a.id.clone(),
                },
                item_id: item.id.clone(),
                expected_rev: 2,
                include_archived: false,
            })
            .await
            .expect("forget item");
        assert_eq!(outcome.cleanup.state, CleanupState::Completed);

        drop(service);
        let _ = flowy_core::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn memory_service_rejects_foreign_file_and_enforces_preview_limit() {
        let (dir, db_path) = scratch_db("reject-and-limit");
        let bad_path = dir.join("foreign.sqlite");
        let sentinel = b"NOT_SQLITE_BYTES".to_vec();
        flowy_core::fs::write(&bad_path, &sentinel).expect("write sentinel");
        assert!(matches!(
            MemoryService::open(&bad_path),
            Err(MemoryError::InvalidDatabaseFile { .. })
        ));
        assert_eq!(
            flowy_core::fs::read(&bad_path).expect("read sentinel"),
            sentinel
        );

        let service = MemoryService::open(&db_path).expect("open valid db");
        let mut refs = Vec::new();
        for idx in 0..6 {
            let created = service
                .create_item(CreateItemInput {
                    subject_id: SELF_SUBJECT_ID.to_owned(),
                    matter_id: None,
                    category: MemoryCategory::Note,
                    title: format!("全局记忆 {idx}"),
                    body: format!("内容 {idx}"),
                })
                .await
                .expect("create self item");
            refs.push(PreviewSelectionRef {
                item_id: created.id,
                expected_rev: 1,
            });
        }
        // Include a duplicate of the first ref; deduplication keeps 5 unique items and flags truncation for the 6th.
        let mut with_dup = vec![refs[0].clone()];
        with_dup.extend(refs);
        let query_gen = service.current_query_generation();
        let resolved = service
            .resolve_dialogue_preview(
                DialogueScope::Global,
                with_dup,
                query_gen,
            )
            .await
            .expect("resolve 6 items");
        match resolved {
            ScopedReadOutcome::Fresh { value, .. } => {
                assert_eq!(value.items.len(), MAX_DIALOGUE_PREVIEW_ITEMS);
                assert!(value.truncated_over_limit);
            }
            ScopedReadOutcome::Stale { .. } => panic!("expected fresh"),
        }

        // Management scoped read, history, cleanup status, and retry cleanup work via worker.
        let manage_page = service
            .list_manage_items(
                ManageItemQuery {
                    scope: ManageScope::SelfGlobal,
                    search_query: "全局记忆".to_owned(),
                    include_muted: false,
                    include_archived: false,
                    page: PageRequest::default(),
                },
                query_gen,
            )
            .await
            .expect("list manage items");
        assert!(matches!(
            manage_page,
            ScopedReadOutcome::Fresh { value, .. } if value.items.len() == 6
        ));
        assert_eq!(
            service
                .cleanup_status()
                .await
                .expect("cleanup status")
                .state,
            CleanupState::Completed
        );
        assert_eq!(
            service.retry_cleanup().await.expect("retry cleanup").state,
            CleanupState::Completed
        );

        // Archiving a matter makes verify_active_matter return None.
        let matter = service
            .create_subject(CreateSubjectInput {
                kind: SubjectKind::Matter,
                name: "待归档事项".to_owned(),
                contact_org: None,
            })
            .await
            .expect("create matter");
        service
            .archive_subject(matter.id.clone(), 1)
            .await
            .expect("archive");
        assert!(
            service
                .verify_active_matter(matter.id)
                .await
                .expect("verify archived")
                .is_none()
        );

        drop(service);
        let _ = flowy_core::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn memory_service_drop_while_job_in_flight_does_not_self_join_deadlock()
     {
        use std::future::Future;
        use std::task::{Context, Waker};
        use std::time::Duration;

        let (dir, db_path) = scratch_db("drop-in-flight");
        let service = MemoryService::open(&db_path).expect("open service");

        // Block the worker thread on a channel so a queued scoped-read job is guaranteed
        // to remain in-flight when both the future and the last MemoryService drop.
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let mut blocker_fut = Box::pin(service.dispatch(move |_store| {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
            Ok(())
        }));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(blocker_fut.as_mut().poll(&mut cx).is_pending());
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("worker entered blocker");

        let query_gen = service.current_query_generation();
        let mut read_fut = Box::pin(service.list_manage_items(
            ManageItemQuery {
                scope: ManageScope::SelfGlobal,
                search_query: String::new(),
                include_muted: false,
                include_archived: false,
                page: PageRequest::default(),
            },
            query_gen,
        ));
        // First poll enqueues the WorkerJob behind the blocker and suspends on oneshot.
        assert!(read_fut.as_mut().poll(&mut cx).is_pending());

        // Drop both futures BEFORE releasing the blocker, then drop the last MemoryService
        // on a helper thread with a hard timeout so any self-join deadlock fails fast.
        drop(read_fut);
        drop(blocker_fut);
        let (dropped_tx, dropped_rx) = mpsc::channel::<()>();
        let releaser = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            let _ = release_tx.send(());
        });
        let dropper = thread::spawn(move || {
            drop(service);
            let _ = dropped_tx.send(());
        });
        dropped_rx.recv_timeout(Duration::from_secs(5)).expect(
            "dropping MemoryService while job in-flight must not deadlock",
        );
        let _ = releaser.join();
        let _ = dropper.join();
        let _ = flowy_core::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn memory_service_post_await_stale_generation_drops_buffered_fresh_result()
     {
        use std::future::Future;
        use std::task::{Context, Waker};
        use std::time::Duration;

        let (dir, db_path) = scratch_db("post-await-stale");
        let service = MemoryService::open(&db_path).expect("open service");

        let item = service
            .create_item(CreateItemInput {
                subject_id: SELF_SUBJECT_ID.to_owned(),
                matter_id: None,
                category: MemoryCategory::Fact,
                title: "竞态条目".to_owned(),
                body: "即将遗忘".to_owned(),
            })
            .await
            .expect("create item");

        // Pause the worker thread so the read future enqueues deterministically under gen1.
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let mut blocker_fut = Box::pin(service.dispatch(move |_store| {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
            Ok(())
        }));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(blocker_fut.as_mut().poll(&mut cx).is_pending());
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("worker entered blocker");

        let gen1 = service.current_query_generation();
        let mut buffered_read = Box::pin(service.list_dialogue_candidates(
            DialogueCandidateQuery {
                scope: DialogueScope::Global,
                search_query: String::new(),
                page: PageRequest::default(),
            },
            gen1,
        ));
        assert!(buffered_read.as_mut().poll(&mut cx).is_pending());

        // Release blocker and run a fence job to guarantee the worker ALREADY finished
        // `buffered_read` under gen1 and placed `Fresh` inside its oneshot buffer.
        release_tx.send(()).expect("release worker");
        blocker_fut.await.expect("blocker completed");
        service.dispatch(|_| Ok(())).await.expect("worker fence");

        // Now advance generation via `forget_item` BEFORE polling `buffered_read` again!
        service
            .forget_item(ForgetItemInput {
                scope: ManageScope::SelfGlobal,
                item_id: item.id,
                expected_rev: 1,
                include_archived: false,
            })
            .await
            .expect("forget advances generation");
        let gen2 = service.current_query_generation();
        assert!(gen2 > gen1);

        let outcome = buffered_read
            .await
            .expect("post-await stale check succeeds");
        assert_eq!(
            outcome,
            ScopedReadOutcome::Stale {
                requested_generation: gen1,
                current_generation: gen2,
            }
        );

        drop(service);
        let _ = flowy_core::fs::remove_dir_all(&dir);
    }
}
