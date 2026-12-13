---
name: verify-flowy-agent-protocols
description: "Formally model-check Flowy 1.8's two highest-risk concurrency and crash-recovery protocols with TLA+/TLC via the `statechart` skill: (1) four-layer work execution, deferred-terminal settlement, and cancellation ownership (`WorkCancelSettlement`); (2) multi-root CAS refcount/pin/GC quota ledger, Level-1 `<db>-writer.lock` exclusion, Schema v5 per-WAL vouchers, boot `Prepared` recovery, and 5-step crash-resumable WAL rollback (`CasRollbackWal`). Use before or after changing `acceptance.rs`, `session_ledger.rs`, `turn_runner.rs`, `work_pool.rs`, `work_queue_sync.rs`, `lifecycle_runner.rs`, `submit.rs`, `effect_settlement.rs`, `cas_store.rs`, `cas_blob_io.rs`, `rollback_executor.rs`, `prepared_recovery.rs`, `writer_lock.rs`, `mutation_guard.rs`, `runtime_maintenance.rs`, or `report_binding.rs`."
---

# Verify Flowy Agent Protocols (TLA+ / TLC)

Formal model checks for the two concurrency and crash-recovery protocols in `flowy18_wip/` where ordering races and mid-step crashes cause silent state corruption that unit tests rarely reach.

- **Tool**: TLA+ / TLC invoked through the `statechart` skill (chosen because both protocols are bounded finite-state concurrency/crash interleaving problems where exhaustive BFS over every step order is fast and cheap to rerun in `<10s`).
- **Sync commit**: `401937cf0` (`WorkCancelSettlement`); `CasRollbackWal` updated and verified against Schema v5 + PR-4C-3 (`feat/flowy18-4c3-crash-recovery-and-host-wiring`, squash commit pending merge — advance once merged on `main`).
  - Advance this sync commit **only** after verifying that every covered Rust file's indivisible steps still match the TLA+ actions at the new commit (use `maintain-formal-verification-skill` when bringing the models back into line).

## Covered Source Files & Functions

If your diff touches any file below, rerun the matching TLA+ model before opening a PR.

| Protocol | Rust file (under `flowy18_wip/crates/`) | Covered functions / types |
| --- | --- | --- |
| `WorkCancelSettlement` | `flowy-agent-core/src/acceptance.rs` | `AcceptanceQueue::{take, bind, complete, release, give_up, cancel, release_uncommitted_leases_except}`, `ReceiptState` |
| `WorkCancelSettlement` | `flowy-agent-core/src/engine/session_ledger.rs` | `Engine::settle_deferred_error_cancel`, `TurnState`, `pending_cards`, `submission_outcomes` |
| `WorkCancelSettlement` | `flowy-agent-core/src/engine/turn_runner.rs` | `Engine::{request_cancel, settle_cancelled_run, run_prepared}` |
| `WorkCancelSettlement` | `flowy-agent/src/handle/work/work_pool.rs` | `WorkPoolCoordinator::{claim_slot_for_task, settle_task_status, reconcile_running_task_status, reconcile_orphaned_running_rows}`, `WorkSlotLease::release_slot_after_sqlite_settled` |
| `WorkCancelSettlement` | `flowy-agent/src/handle/work/work_queue_sync.rs` | `claim_target_work_in_tx`, `settle_work_status_in_store`, `reconcile_running_status_in_store`, `reconcile_orphaned_running_in_store` |
| `WorkCancelSettlement` | `flowy-agent/src/handle/work/lifecycle_runner.rs` | `AgentRuntime::{cancel_session_locked, cancel_receipt_locked, await_fast_cancel_settle}` |
| `WorkCancelSettlement` | `flowy-agent/src/handle/submit.rs` | `DeferredTerminalGuard` (monotonic `turn_generation`), `persist_index` on turn start, post-turn claim/slot/router settlement |
| `WorkCancelSettlement` | `flowy-agent/src/handle/mod.rs` | `DeferredTerminalSlot`, `HostState::flush_deferred_terminal_status_for_generation` |
| `WorkCancelSettlement` | `flowy-agent/src/handle/observer.rs` | `UiObserver::{finished, stop_settled, stop_settled_waiting_for_user, finish_session_settle}`, `persist_index_with_status`, `persist_index`, `import_engine_sessions`, `live_status` |
| `WorkCancelSettlement` | `flowy-agent/src/handle/queue/effect_settlement.rs` | `AgentRuntime::{has_owned_claim, finish_accepted_if_owned}` |
| `WorkCancelSettlement` | `flowy-agent/src/handle/boot.rs` | cold-boot `index.json` hydration, lease release, `reconcile_orphaned_running_rows`, `persist_index` repair |
| `CasRollbackWal` | `flowy-agent-store/src/cas_store.rs` | `CasStore::{open, open_existing, open_existing_for_workspace, store_bytes, backup_file, commit_file_backup_with_tx, release_ref, release_rollback_pin, consume_wal_rollback_pin_in_tx, collect_garbage, collect_garbage_across_roots, reconcile_unique_legacy_roots}`, `QuotaSnapshot` |
| `CasRollbackWal` | `flowy-agent-store/src/cas_blob_io.rs` | `probe_existing_safe_cas_dir`, `probe_existing_safe_workspace_cas_dir`, `find_innermost_safe_cas_dir`, `dedupe_existing_safe_cas_roots`, `same_physical_dir`, `vacate_cas_object`, `publish_staged` |
| `CasRollbackWal` | `flowy-agent-store/src/rollback_executor.rs` | `PreparedMutationGuard`, `RollbackExecutor::{begin_prepared_mutation, record_prepared_mutation, commit_mutation, abort_prepared_mutation, plan_rollback, prepare_step, apply_wal_step, restore_from_cas_atomic, execute_next_step, resume_incomplete_plans_report}` |
| `CasRollbackWal` | `flowy-agent-store/src/prepared_recovery.rs` | `RollbackExecutor::recover_unmutated_prepared_mutations`, `PreparedRecoveryReport` |
| `CasRollbackWal` | `flowy-agent-store/src/sqlite_runtime/writer_lock.rs` | `WriterLockGate`, `WriterSharedGuard`, `WriterExclusiveGuard` (`<db>-writer.lock`) |
| `CasRollbackWal` | `flowy-agent-store/src/schema/v5_writer_protocol.sql` | Schema v5 `wal_rollback_pins.writer_protocol` + `mutation_wal.writer_protocol` columns and 30 v5 write-version triggers |
| `CasRollbackWal` | `flowy-agent-store/src/sqlite_runtime/short_write_tx.rs` | `ShortWriteTx::reserve_quota_bytes` |
| `CasRollbackWal` | `flowy-agent-store/src/sqlite_runtime/wal_verify_tx.rs` | `ShortWriteTx::{append_mutation_wal, save_verify_report_for_path}` |
| `CasRollbackWal` | `flowy-agent/src/handle/work/mutation_guard.rs` | `build_guarded_write_hook`, `LivePreparedWriteToken`, `execute_verified_rollback` |
| `CasRollbackWal` | `flowy-agent/src/handle/work/runtime_maintenance.rs` | `run_boot_recovery_with_guard`, `run_post_undo_housekeeping`, `discover_safe_cas_roots`, `resolve_cas_root_for_task` |
| `CasRollbackWal` | `flowy-agent/src/verify/report_binding.rs` | `bind_and_persist_report`, `persist_live_verify_report`, `verify_report_freshness` |

## Properties Checked (Plain Language)

### Protocol 1: `WorkCancelSettlement`

1. **`SlotSyncInvariant`**
   - **Property**: Every SQLite `work_queue` row in `running` points to a unique `WorkPoolCoordinator` in-memory slot held by that exact task, and zero slots remain occupied once all turns are idle.
   - **Harm if broken**: Two background workers collide on the same `assigned_slot`, or a crashed/cancelled worker permanently leaks a slot out of the 4-slot pool.
2. **`CancelNotResurrected`**
   - **Property**: Once a receipt is `Cancelled`, it stays `Cancelled` in both `AcceptanceQueue` and SQLite; once a session turn is cancelled and exits reaping, neither live nor durable state is overwritten back to `Error`, `Completed`, or `Running`.
   - **Harm if broken**: A delayed `DeferredTerminalGuard::drop` or stale `finish_accepted_if_owned` flips a user-cancelled session back into `Failed`/`Completed` or re-runs cancelled work.
3. **`DurableLiveAgreement`**
   - **Property**: Once no deferred terminal status is pending and the turn is idle, `HostState.live.status` equals durable `Engine.TurnState` (no silent bounce after cold restart).
   - **Harm if broken**: The UI displays one status (`Stopped` or `WaitingForUser`) while `history.json` holds another (`Error` or `Stopped`), causing status flicker on restart and misrouting retry/cancel gates.
4. **`ParkedCardPreserved`**
   - **Property**: Cancelling a Router session that holds parked `pending_cards` never clears those cards and restores both durable and live status to `WaitingForUser`.
   - **Harm if broken**: Pending user approval or disambiguation cards disappear or stop showing `WaitingForUser` when an unrelated Router turn is stopped.
5. **`ReceiptOwnershipIsolation`**
   - **Property**: Cancelling an unattempted, unbound, stale-submission, or sibling receipt never cancels another turn's session, and `finish_accepted_if_owned` only settles claims owned by `(session_id, submission_id)`.
   - **Harm if broken**: Cancelling one queued or retrying receipt kills an active sibling turn or clobbers a completed session.

### Protocol 2: `CasRollbackWal`

1. **`RefCountBackedByBlob`**
   - **Property**: Whenever SQLite `cas_object_roots` holds `ref_count > 0` for `(root, sha256)`, that exact root's immutable `.flowy/cas/<sha256>` blob exists on disk, and every live global/legacy ref has a healthy backing blob.
   - **Harm if broken**: Concurrent `collect_garbage_across_roots`, cross-root unlink, stale post-commit unlink after republish, or `release_rollback_pin` deletes a live backup blob, making user undo fail permanently with `MissingCasObject`.
2. **`QuotaLedgerExact`**
   - **Property**: `quota_ledger.used_regular_bytes` and `used_rollback_bytes` always equal the exact byte sums of live regular and rollback-pinned rows in `cas_objects`, and regular writes never encroach on `rollback_reserve_bytes`.
   - **Harm if broken**: Quota leaks slowly starve future backups or allow regular CAS traffic to exhaust the isolated 128 MiB rollback reserve.
3. **`VoucherFloorAndSumExact`**
   - **Property**: Per-root `rollback_pin_count` never drops below live `wal_rollback_pins` vouchers for `(root, sha256)`, never exceeds per-root `ref_count`, and global `cas_objects.ref_count` equals the sum of per-root refs plus any unattributed pre-v3 legacy refs.
   - **Harm if broken**: Public `release_rollback_pin` or duplicate consumption steals another task's live rollback backup pin.
4. **`CrashResumeIdempotent`**
   - **Property**: Even if the process crashes and restarts at any of the 5 rollback steps, a `Completed` rollback plan leaves every rolled-back WAL entry `RolledBack` and every workspace file restored to its exact pre-image; externally tampered files fail closed (`Failed`); boot recovery never auto-aborts a non-tail `Prepared` WAL entry (`wal_seq < MAX(wal_seq)`); and `verify_report_freshness` never reports `Fresh` after disk bytes drift, bound WAL rollback (`walState[reportBoundSeq] = "RolledBack"`), or a newer same-file WAL write (`LatestNonFailedSeqFor(f)`), while unrelated sibling file writes preserve freshness.
   - **Harm if broken**: Crash-resumed undo corrupts workspace files, auto-aborts historical `Prepared` entries, silently overwrites external user edits, or lets a stale verification report pass the host delivery gate.
5. **`TerminalQuotaSettled`**
   - **Property**: Every `Prepared`/`Committed` WAL entry holds its exact `(cas_root, before_sha256)` voucher, every `Failed`/`RolledBack` entry holds zero vouchers, and once all tasks settle with zero non-WAL refs and no pending GC/unlink, `used_rollback_bytes == 0` and `used_regular_bytes == 0`.
   - **Harm if broken**: Aborted or rolled-back mutations permanently leak 128 MiB rollback reserve quota.
6. **`LiveWriterNotAutoAborted`**
   - **Property**: Whenever a compliant writer holds Level-1 shared `<db>-writer.lock` (`writerActive[t]`), its in-flight tail `Prepared` WAL entry and voucher are never auto-aborted by concurrent boot recovery.
   - **Harm if broken**: Concurrent boot recovery flips an active writer's `Prepared` row to `Failed` and strips its backup before disk rename, causing `MutationNotPrepared` and unrecoverable partial writes.
7. **`WrongRootNeverMutatesPlanOrTarget`**
   - **Property**: An executor opened on a non-owning CAS root never mutates another root's `rollback_plans` row or target file; active rollback steps always run on the owning root, and plans only fail closed due to real external tamper or missing own-root CAS blob.
   - **Harm if broken**: Cross-workspace boot recovery poisons healthy sibling workspace plans to `Failed` or touches wrong-workspace files.

## How to Run

Read every result through the `statechart` skill. Always point `--out` at a **new or empty scratch directory outside the repo** so TLC artifacts never dirty the git checkout.

From repo root (macOS/Linux via `statechart` wrapper, or Windows via `node`):

```pwsh
# Protocol 1: WorkCancelSettlement (Windows native Node >= 22.18 / 23.6+)
node --disable-warning=ExperimentalWarning <statechart-skill-dir>/scripts/statechart.ts `
  .agents/skills/verify-flowy-agent-protocols/specs/WorkCancelSettlement.tla `
  --config .agents/skills/verify-flowy-agent-protocols/specs/WorkCancelSettlement.cfg `
  --view .agents/skills/verify-flowy-agent-protocols/views/work_cancel.mjs `
  --out <empty-scratch-dir>/work-cancel

# Protocol 2: CasRollbackWal (Windows native Node >= 22.18 / 23.6+)
node --disable-warning=ExperimentalWarning <statechart-skill-dir>/scripts/statechart.ts `
  .agents/skills/verify-flowy-agent-protocols/specs/CasRollbackWal.tla `
  --config .agents/skills/verify-flowy-agent-protocols/specs/CasRollbackWal.cfg `
  --view .agents/skills/verify-flowy-agent-protocols/views/cas_rollback.mjs `
  --out <empty-scratch-dir>/cas-rollback
```

Inspect `<out>/report.md` first (plain-language pass/fail summary and shortest bug paths), `<out>/chart.mmd` when generated (Mermaid statechart), and `<out>/tlc.out` for raw TLC state counts and timings.

## Known Findings (Wave 2.9A / PR-3.0A / PR-3B / PR-4C-3 Hardening)

- **`CasRollbackWal` (PR-4C-3 Schema v5 + Level-1 `<db>-writer.lock`)**: **PASS** (`314,071` states generated, `83,984` distinct states, depth `25`, `0` queue remaining, `8s` TLC, exit `0`). All **7 invariants** + `NoDeadlock` hold across 3 orthogonal profiles (`MultiStepVerify`, `DualTaskMultiRoot`, `MixedLegacy`), modeling Level-1 shared-vs-exclusive writer lock (`<db>-writer.lock`, including exclusive rollback lock), post-rename abort rejection, wrong-root rollback isolation, tail-only `Prepared` boot recovery, unpinned `RollbackPinned -> Regular` quota demotion, and `cleanup_failed_publish` ownership checks (incorporating `WriterAndRepair.tla` failed-publish safety). All **7+1 independent fault-injection variants** (single-constant `Fault` mutations) exit `1` with minimal counterexamples:
  - `NoVoucherFloor` -> `VoucherFloorAndSumExact` (depth 3, 21 distinct)
  - `DuplicateConsume` -> `VoucherFloorAndSumExact` (depth 7, 3,138 distinct)
  - `CrossRootUnlink` -> `RefCountBackedByBlob` (depth 5, 334 distinct)
  - `NoWriterGuard` -> `LiveWriterNotAutoAborted` (depth 3, 23 distinct)
  - `NoTailRecheck` -> `CrashResumeIdempotent` (depth 7, 2,176 distinct)
  - `StaleUnlink` -> `RefCountBackedByBlob` (depth 5, 284 distinct)
  - `WrongRoot` -> `WrongRootNeverMutatesPlanOrTarget` (depth 4, 81 distinct)
  - `SharedUndoLock` -> `LiveWriterNotAutoAborted` (depth 4) + `NoDeadlock` (depth 9)
- **`WorkCancelSettlement`**: **PASS** (9,028 distinct states, 29,638 generated, `1s` TLC; all 5 invariants — `SlotSyncInvariant`, `CancelNotResurrected`, `DurableLiveAgreement`, `ParkedCardPreserved`, `ReceiptOwnershipIsolation` — + `NoDeadlock` hold). Wave 2.9A and PR-3B closed all historical findings plus the dual-file `index.json`/`history.json` cold-restart cancel resurrection bug:
  1. **`DurableLiveAgreement` (fixed)** — `import_engine_sessions` in `observer.rs` now reconciles `live.status` strictly against durable `record.status` instead of forcing `TurnStatus::WaitingForUser` when `!record.pending_cards.is_empty()` and durable status is `Error`.
  2. **`ParkedCardPreserved` (fixed)** — `cancelled_terminal_status(record)` in `turn_runner.rs` preserves `TurnState::WaitingForUser` on Router sessions with parked `pending_cards` in both `!fence_active` `request_cancel` and `settle_cancelled_run`, propagated atomically via `TurnObserver::stop_settled_waiting_for_user` (`observer.rs`) and `lifecycle_runner.rs` (`await_fast_cancel_settle`, `cancel_session_locked`).
  3. **`DeferredTerminalGuard` turn-generation isolation (fixed)** — `deferred_terminal_statuses` in `handle/mod.rs` & `submit.rs` now keys each armed slot with `DeferredTerminalSlot { generation, status }` and flushes via `flush_deferred_terminal_status_for_generation` so a late Turn 1 drop cannot pop or flush Turn 2's deferred status slot.
  4. **Dual-file `index.json`/`history.json` crash cancel resurrection (fixed in PR-3B)** — `WorkCancelSettlement.tla` now explicitly models persisted `indexStatus` (`sessions/index.json`) and the crash window (`indexSyncPending` / `PersistCancelIndex`) between `settle_deferred_error_cancel` (`lifecycle_runner.rs:337`) and `persist_index` (`lifecycle_runner.rs:382`) after `finish_session_settle` (`observer.rs:804`) eagerly wrote `TurnStatus::Error`. Before the fix, TLC caught a 4-step counterexample breaking both `CancelNotResurrected` and `DurableLiveAgreement` (`index.json = Error`, `history.json = Stopped` resurrected `Error` on cold restart). `import_engine_sessions` in `observer.rs` now reconciles durable `TurnState::Stopped` (and stale-`Error` `TurnState::Completed`) over stale `index.json` without clobbering host-only `TurnStatus::DeliveryFailed` or unmatched later reruns.

## Scope, Bounds & Omissions

- **`WorkCancelSettlement` bounds**: 2 sessions (`router` with a parked card, `worker` without), 2 receipts (`r1`, `r2` across both cross-session and same-session sibling topologies), 2 work slots, `MaxAttempts = 2`, `MaxCrashes = 1`, 2 sequential submission IDs (`sub1`, `sub2`).
  - **Omitted**: `DeliveryFailed` / `SavingFiles` finalizing sub-phases, >2 concurrent sessions/slots, retry backoff wall-clock timers, JSONL torn-tail corruption, and multi-turn overlapping `DeferredTerminalGuard` drops on the same session (guarded in Rust by monotonic `turn_generation: u64` keys in `submit.rs` & `handle/mod.rs` and covered by unit test `w29a_deferred_terminal_guard_generation_isolates_turn1_drop_from_turn2`).
- **`CasRollbackWal` bounds**: 2 roots (`r1`, `r2`), 2 tasks (`t1` up to 2 WAL entries, `t2` 1 WAL entry), 2 digests (`d1`, `d2`), 3 files (`f1`, `f2`, `f3`), 3 initial profiles (`MultiStepVerify`, `DualTaskMultiRoot`, `MixedLegacy`), per-task writer crash (`WriterProcessCrash`) plus full process crash (`MaxCrashes = 1`), unit byte weights (`RegularLimit = 2`, `RollbackReserve = 2`).
  - **Omitted & bounded-check honesty**: Finite-state safety checking proves all 7 safety invariants and deadlock-freedom within these bounds, and does **not** prove eventual disk reclamation (liveness) of unreferenced orphan blobs left on disk after a crash between Step 5 SQLite commit and post-commit `vacate_and_remove_local_blob` (Window 4): those blobs remain safely reusable on same-digest republish and are explicitly not deleted blindly by metadata-only GC. Also omitted from the state space (verified directly by Rust tests in `store_contracts.rs`, `cas_rollback.rs`, `pr4c3_crash_recovery.rs`, and `work_pool_tests.rs`): Schema v4->v5 upgrade/downgrade and stale v4 connection triggers (`v5_writer_protocol.sql`), file-creation rollback (`before_sha256 == None`), `VolumeFileId` replacement drift with identical bytes, OS-native directory identity / symlink / junction / Windows long-path checks, and mid-transaction SQLite I/O failures.
- **Chart budget note**: Both models explore ~9k–87k distinct states (above `statechart`'s 500-state full-graph budget), so `statechart` runs full exhaustive invariant verification on every run and writes `chart.mmd` automatically whenever a rule breaks (drawing the shortest bug paths).

## Telling a Real Product Bug from Model Drift

When `statechart` exits `1` and prints a shortest counterexample in `report.md`:

1. **Replay the numbered path step by step against the real Rust code** (open each mapped file/function in the coverage table above).
2. **If every transition in the counterexample is reachable in the Rust code**: it is a **real product bug**. Write a focused Rust regression test that reproduces the exact step sequence before fixing the code. Never weaken an invariant to silence a real finding.
3. **If a step in the counterexample is impossible in the Rust code** (for example, a new lock, guard, or state check was added after commit `401937cf0`): it is **model drift**. Update the `.tla` action to match the new Rust atomic step, rerun `statechart`, prove the updated check still catches a broken variant, and then advance the sync commit via `maintain-formal-verification-skill`.
