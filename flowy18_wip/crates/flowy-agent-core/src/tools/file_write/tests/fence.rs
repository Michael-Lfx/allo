//! Stop a blocking file tool at an exact persistence boundary. The controller
//! revokes the attempt from another thread before the writer may continue.
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use flowy_agent_store::{
    BootId, CasStore, ContentDigest, HostImmutableConfig,
    PreparedMutationGuard, PreparedRecoveryReport, RollbackExecutor,
    RuntimeStore, TaskId, WalIntentState,
};
use serde_json::json;

use super::{TempDir, ctx};
use crate::tools::{
    GuardedWriteHook, PreparedWriteToken, ToolRegistry, WriteFence,
    register_builtin_tools_with_backup,
    register_builtin_tools_with_guarded_write,
};
use crate::types::ToolExecutionResult;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Prepared,
    TempReady,
    Replaced,
    Committed,
}

#[derive(Clone)]
struct Stop {
    at: Stage,
    controller: mpsc::Sender<mpsc::Sender<()>>,
}

impl Stop {
    fn checkpoint(&self, stage: Stage) {
        if self.at == stage {
            let (release, wait) = mpsc::channel();
            self.controller.send(release).unwrap();
            wait.recv_timeout(flowy_core::test_wait_timeout(
                Duration::from_secs(5),
            ))
            .expect("controller must revoke before releasing the writer");
        }
    }
}

struct WalToken(PreparedMutationGuard);

impl PreparedWriteToken for WalToken {
    fn commit(self: Box<Self>, bytes: &[u8]) -> Result<(), String> {
        self.0
            .commit(ContentDigest::from_bytes(bytes))
            .map_err(|e| e.to_string())
    }

    fn abort(self: Box<Self>, _: &str) -> Result<(), String> {
        self.0.abort().map_err(|e| e.to_string())
    }
}

struct Observed {
    token: Box<dyn PreparedWriteToken>,
    stop: Stop,
}

impl PreparedWriteToken for Observed {
    fn write_fence(&self) -> Option<&WriteFence> {
        self.stop.checkpoint(Stage::TempReady);
        self.token.write_fence()
    }

    fn commit(self: Box<Self>, bytes: &[u8]) -> Result<(), String> {
        self.stop.checkpoint(Stage::Replaced);
        self.token.commit(bytes)?;
        self.stop.checkpoint(Stage::Committed);
        Ok(())
    }

    fn abort(self: Box<Self>, reason: &str) -> Result<(), String> {
        self.token.abort(reason)
    }
}

fn open(root: &Path) -> Arc<RuntimeStore> {
    Arc::new(
        RuntimeStore::open(
            root.join("runtime.sqlite"),
            BootId::generate(),
            HostImmutableConfig::default(),
        )
        .unwrap(),
    )
}

fn temporary_files(ws: &Path) -> Vec<Vec<u8>> {
    std::fs::read_dir(ws)
        .unwrap()
        .map(Result::unwrap)
        .filter(|item| item.file_name().to_string_lossy().starts_with(".flw."))
        .map(|item| std::fs::read(item.path()).unwrap())
        .collect()
}

async fn race(at: Stage) {
    let dir = TempDir::new("write-fence");
    let ws = dir.0.join("workspace");
    std::fs::create_dir(&ws).unwrap();
    let file = ws.join("A.txt");
    std::fs::write(&file, "original").unwrap();
    let store = open(&dir.0);
    let task = TaskId::new("retarget").unwrap();
    let fence = WriteFence::default();
    let executor = RollbackExecutor::new(
        CasStore::for_workspace(&ws, store.clone()).unwrap(),
    );
    let tid = task.clone();
    let fenced = fence.guard(Some(Arc::new(move |path| {
        let guard = executor
            .begin_prepared_mutation(&tid, path, None)
            .map_err(|e| e.to_string())?;
        Ok(Box::new(WalToken(guard)))
    })));
    let (controller, reached) = mpsc::channel();
    let stop = Stop { at, controller };
    let hook: GuardedWriteHook = Arc::new(move |path| {
        let token = fenced(path)?;
        stop.checkpoint(Stage::Prepared);
        Ok(Box::new(Observed {
            token,
            stop: stop.clone(),
        }))
    });
    let registry = ToolRegistry::new();
    register_builtin_tools_with_guarded_write(&registry, Some(hook));
    let published = matches!(at, Stage::Replaced | Stage::Committed);
    let writer = tokio::spawn({
        let run = ctx(ws.clone());
        async move {
            registry
                .execute(
                    "call".into(),
                    "write_file".into(),
                    json!({"path":"A.txt","content":"attempt"}),
                    run,
                )
                .await
        }
    });
    let release = tokio::task::spawn_blocking(move || {
        reached
            .recv_timeout(flowy_core::test_wait_timeout(Duration::from_secs(5)))
    })
    .await
    .unwrap()
    .expect("writer must reach checkpoint");
    let wal = store.list_mutation_wal(&task).unwrap();
    assert_eq!(wal.len(), 1);
    assert_eq!(
        wal[0].intent_state,
        if at == Stage::Committed {
            WalIntentState::Committed
        } else {
            WalIntentState::Prepared
        }
    );
    if at == Stage::TempReady {
        assert_eq!(temporary_files(&ws), vec![b"attempt".to_vec()]);
    } else {
        assert_eq!(temporary_files(&ws).len(), 0);
    }
    fence.revoke();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        if published { "attempt" } else { "original" }
    );
    if published {
        std::fs::write(&file, "user edit").unwrap();
    }
    release.send(()).unwrap();
    let result = writer.await.unwrap();
    if published {
        assert!(!result.is_error(), "{result:?}");
    } else {
        assert!(
            matches!(result,
                ToolExecutionResult::Error { ref code, .. } if code == "CANCELLED"
            ),
            "{result:?}"
        );
    }
    assert_eq!(temporary_files(&ws).len(), 0);
    let expected = if published { "user edit" } else { "original" };
    assert_eq!(std::fs::read_to_string(&file).unwrap(), expected);
    drop(store);
    let reopened = open(&dir.0);
    let exclusive = reopened.try_lock_writer_exclusive().unwrap().unwrap();
    let cas =
        CasStore::open_existing_for_workspace(&ws, reopened.clone()).unwrap();
    let recovery = RollbackExecutor::new(cas.clone())
        .recover_unmutated_prepared_mutations(&exclusive)
        .unwrap();
    assert_eq!(recovery, PreparedRecoveryReport::default());
    let wal = reopened.list_mutation_wal(&task).unwrap();
    assert_eq!(wal.len(), 1);
    assert_eq!(
        wal[0].before_sha256,
        Some(ContentDigest::from_bytes(b"original"))
    );
    if published {
        assert_eq!(wal[0].intent_state, WalIntentState::Committed);
        assert_eq!(
            wal[0].after_sha256,
            Some(ContentDigest::from_bytes(b"attempt"))
        );
    } else {
        assert_eq!(wal[0].intent_state, WalIntentState::Failed);
        assert_eq!(wal[0].after_sha256, None);
        assert_eq!(cas.quota_snapshot().unwrap().used_rollback_bytes, 0);
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), expected);
    assert_eq!(temporary_files(&ws).len(), 0);
}

#[tokio::test]
async fn stop_after_prepare_aborts_wal() {
    race(Stage::Prepared).await;
}

#[tokio::test]
async fn stop_after_temp_sync_prevents_replace() {
    race(Stage::TempReady).await;
}

#[tokio::test]
async fn stop_after_replace_commits_written_digest_preserving_user_edit() {
    race(Stage::Replaced).await;
}

#[tokio::test]
async fn stop_after_commit_preserves_user_edit() {
    race(Stage::Committed).await;
}

#[tokio::test]
async fn cancel_after_backup_must_not_publish_write_or_edit() {
    for (tool, args) in [
        ("write_file", json!({"path":"A.txt", "content":"stale"})),
        (
            "edit_file",
            json!({"path":"A.txt", "old_string":"original", "new_string":"stale"}),
        ),
    ] {
        let dir = TempDir::new("cancel-after-backup");
        let file = dir.0.join("A.txt");
        std::fs::write(&file, "original").unwrap();
        let run = ctx(dir.0.clone());
        let signal = run.signal.clone();
        let registry = ToolRegistry::new();
        register_builtin_tools_with_backup(
            &registry,
            Some(Arc::new(move |_| {
                signal.cancel();
                Ok(())
            })),
        );
        let result = registry
            .execute("cancel".into(), tool.into(), args, run)
            .await;
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "original",
            "{tool} published after cancellation: {result:?}"
        );
        assert!(matches!(
            result,
            ToolExecutionResult::Error { code, .. } if code == "CANCELLED"
        ));
    }
}

#[tokio::test]
async fn old_registry_copy_cannot_write_after_revocation_or_new_attempt() {
    let dir = TempDir::new("revoked-registry");
    let target = dir.0.join("A.txt");
    std::fs::write(&target, "original").unwrap();
    let registry = ToolRegistry::new();
    let first = WriteFence::default();
    register_builtin_tools_with_guarded_write(
        &registry,
        Some(first.guard(None)),
    );
    let stale = registry.fork();
    first.revoke();
    first.revoke();
    register_builtin_tools_with_guarded_write(
        &registry,
        Some(WriteFence::default().guard(None)),
    );
    let current = registry
        .execute(
            "fresh".into(),
            "write_file".into(),
            json!({"path":"A.txt","content":"fresh"}),
            ctx(dir.0.clone()),
        )
        .await;
    assert!(!current.is_error(), "{current:?}");
    let late = stale
        .execute(
            "late".into(),
            "edit_file".into(),
            json!({"path":"A.txt","old_string":"fresh","new_string":"stale"}),
            ctx(dir.0.clone()),
        )
        .await;
    assert!(late.is_error(), "{late:?}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "fresh");
    assert_eq!(temporary_files(&dir.0).len(), 0);
}
