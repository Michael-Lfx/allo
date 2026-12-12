---
name: verify-flowy-agent-protocols
description: "Formally model-check Flowy 1.8's two highest-risk concurrency and crash-recovery protocols with TLA+/TLC via the `statechart` skill: (1) four-layer work execution, deferred-terminal settlement, and cancellation ownership (`WorkCancelSettlement`); (2) CAS refcount/pin/GC quota ledger and 5-step crash-resumable WAL rollback (`CasRollbackWal`). Use before or after changing `acceptance.rs`, `session_ledger.rs`, `turn_runner.rs`, `work_pool.rs`, `work_queue_sync.rs`, `lifecycle_runner.rs`, `submit.rs`, `effect_settlement.rs`, `cas_store.rs`, `rollback_executor.rs`, or `report_binding.rs`."
---

# Verify Flowy Agent Protocols (TLA+ / TLC)

Formal model checks for the two concurrency and crash-recovery protocols in `flowy18_wip/` where ordering races and mid-step crashes cause silent state corruption that unit tests rarely reach.

- **Tool**: TLA+ / TLC invoked through the `statechart` skill (chosen because both protocols are bounded finite-state concurrency/crash interleaving problems where exhaustive BFS over every step order is fast and cheap to rerun in `<10s`).
- **Sync commit**: `401937cf0` (last confirmed 1-to-1 match between model actions and Rust lock/transaction scopes).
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
| `CasRollbackWal` | `flowy-agent-store/src/cas_store.rs` | `CasStore::{store_bytes, backup_file, commit_staged, release_ref, release_rollback_pin, collect_garbage, collect_garbage_across_roots}`, `QuotaSnapshot` |
| `CasRollbackWal` | `flowy-agent-store/src/rollback_executor.rs` | `RollbackExecutor::{record_prepared_mutation, commit_mutation, abort_prepared_mutation, plan_rollback, prepare_step, apply_wal_step, restore_from_cas_atomic, execute_next_step, resume_incomplete_plans}` |
| `CasRollbackWal` | `flowy-agent-store/src/sqlite_runtime/short_write_tx.rs` | `ShortWriteTx::reserve_quota_bytes` |
| `CasRollbackWal` | `flowy-agent-store/src/sqlite_runtime/wal_verify_tx.rs` | `ShortWriteTx::{append_mutation_wal, save_verify_report_for_path}` |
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
   - **Property**: Whenever SQLite `cas_objects` holds `ref_count > 0`, the immutable `.flowy/cas/<sha256>` file exists on disk.
   - **Harm if broken**: Concurrent `collect_garbage` or `release_rollback_pin` deletes a live or rollback-pinned backup blob, making user undo fail permanently with `MissingCasObject`.
2. **`QuotaLedgerExact`**
   - **Property**: `quota_ledger.used_regular_bytes` and `used_rollback_bytes` always equal the exact byte sums of live regular and rollback-pinned rows in `cas_objects`, and regular writes never encroach on `rollback_reserve_bytes`.
   - **Harm if broken**: Quota leaks slowly starve future backups or allow regular CAS traffic to exhaust the isolated rollback reserve.
3. **`CrashResumeIdempotent`**
   - **Property**: Even if the process crashes and restarts at any of the 5 rollback steps, a `Completed` rollback plan leaves every rolled-back WAL entry `RolledBack` and every workspace file restored to its exact pre-image; externally tampered files fail closed (`Failed`), and `verify_report_freshness` never reports `Fresh` after disk bytes drift, bound WAL rollback (`walState[reportBoundSeq] = "RolledBack"`), or a newer same-file WAL write (`LatestNonFailedSeqFor(f)`), while unrelated sibling file writes preserve freshness.
   - **Harm if broken**: Crash-resumed undo either corrupts workspace files, silently overwrites external user edits, or lets a stale verification report pass the host delivery gate.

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

## Known Findings (Wave 2.9A / PR-3.0A / PR-3B Hardening)

- **`CasRollbackWal`**: **PASS** (9,753 distinct states, `<3s` TLC). All 3 invariants + `NoDeadlock` hold across both sibling writes (`f1 -> f2`, freshness preserved) and same-file 2nd writes (`f1 -> f1`, immediate `Stale` invalidation and 2-step crash-resumable rollback), plus `walState[reportBoundSeq] /= "RolledBack"` enforcement.
- **`WorkCancelSettlement`**: **PASS** (9,028 distinct states, 29,638 generated, `1s` TLC; all 5 invariants — `SlotSyncInvariant`, `CancelNotResurrected`, `DurableLiveAgreement`, `ParkedCardPreserved`, `ReceiptOwnershipIsolation` — + `NoDeadlock` hold). Wave 2.9A and PR-3B closed all historical findings plus the dual-file `index.json`/`history.json` cold-restart cancel resurrection bug:
  1. **`DurableLiveAgreement` (fixed)** — `import_engine_sessions` in `observer.rs` now reconciles `live.status` strictly against durable `record.status` instead of forcing `TurnStatus::WaitingForUser` when `!record.pending_cards.is_empty()` and durable status is `Error`.
  2. **`ParkedCardPreserved` (fixed)** — `cancelled_terminal_status(record)` in `turn_runner.rs` preserves `TurnState::WaitingForUser` on Router sessions with parked `pending_cards` in both `!fence_active` `request_cancel` and `settle_cancelled_run`, propagated atomically via `TurnObserver::stop_settled_waiting_for_user` (`observer.rs`) and `lifecycle_runner.rs` (`await_fast_cancel_settle`, `cancel_session_locked`).
  3. **`DeferredTerminalGuard` turn-generation isolation (fixed)** — `deferred_terminal_statuses` in `handle/mod.rs` & `submit.rs` now keys each armed slot with `DeferredTerminalSlot { generation, status }` and flushes via `flush_deferred_terminal_status_for_generation` so a late Turn 1 drop cannot pop or flush Turn 2's deferred status slot.
  4. **Dual-file `index.json`/`history.json` crash cancel resurrection (fixed in PR-3B)** — `WorkCancelSettlement.tla` now explicitly models persisted `indexStatus` (`sessions/index.json`) and the crash window (`indexSyncPending` / `PersistCancelIndex`) between `settle_deferred_error_cancel` (`lifecycle_runner.rs:337`) and `persist_index` (`lifecycle_runner.rs:382`) after `finish_session_settle` (`observer.rs:804`) eagerly wrote `TurnStatus::Error`. Before the fix, TLC caught a 4-step counterexample breaking both `CancelNotResurrected` and `DurableLiveAgreement` (`index.json = Error`, `history.json = Stopped` resurrected `Error` on cold restart). `import_engine_sessions` in `observer.rs` now reconciles durable `TurnState::Stopped` (and stale-`Error` `TurnState::Completed`) over stale `index.json` without clobbering host-only `TurnStatus::DeliveryFailed` or unmatched later reruns.

## Scope, Bounds & Omissions

- **`WorkCancelSettlement` bounds**: 2 sessions (`router` with a parked card, `worker` without), 2 receipts (`r1`, `r2` across both cross-session and same-session sibling topologies), 2 work slots, `MaxAttempts = 2`, `MaxCrashes = 1`, 2 sequential submission IDs (`sub1`, `sub2`).
  - **Omitted**: `DeliveryFailed` / `SavingFiles` finalizing sub-phases, >2 concurrent sessions/slots, retry backoff wall-clock timers, JSONL torn-tail corruption, and multi-turn overlapping `DeferredTerminalGuard` drops on the same session (guarded in Rust by monotonic `turn_generation: u64` keys in `submit.rs` & `handle/mod.rs` and covered by unit test `w29a_deferred_terminal_guard_generation_isolates_turn1_drop_from_turn2`).
- **`CasRollbackWal` bounds**: 2 workspace files (`f1`, `f2`), 2 sequential WAL mutations (`seq 1` on `f1`; `seq 2` choosing either sibling `f2` or same-file `f1` with per-file `LatestNonFailedSeqFor(f)`), 1 shared regular CAS write on `d1` (exercising `Regular -> RollbackPinned` promotion and both pin/ref release orders), 1 external tamper event (before or during rollback), `MaxCrashes = 1`, unit byte weights (`RegularLimit = 2`, `RollbackReserve = 2`).
  - **Omitted**: File-creation rollback (`before_sha256 == None` -> `remove_readonly_file`), SHA-256 hash collisions, Windows long-path / symlink / junction OS checks (covered by Rust integration tests in `cas_rollback.rs`), and SQLite I/O write errors mid-transaction.
- **Chart budget note**: Both models explore ~4.9k–9.8k distinct states (above `statechart`'s 500-state full-graph budget), so `statechart` runs full exhaustive invariant verification on every run and writes `chart.mmd` automatically whenever a rule breaks (drawing the shortest bug paths).

## Telling a Real Product Bug from Model Drift

When `statechart` exits `1` and prints a shortest counterexample in `report.md`:

1. **Replay the numbered path step by step against the real Rust code** (open each mapped file/function in the coverage table above).
2. **If every transition in the counterexample is reachable in the Rust code**: it is a **real product bug**. Write a focused Rust regression test that reproduces the exact step sequence before fixing the code. Never weaken an invariant to silence a real finding.
3. **If a step in the counterexample is impossible in the Rust code** (for example, a new lock, guard, or state check was added after commit `401937cf0`): it is **model drift**. Update the `.tla` action to match the new Rust atomic step, rerun `statechart`, prove the updated check still catches a broken variant, and then advance the sync commit via `maintain-formal-verification-skill`.
