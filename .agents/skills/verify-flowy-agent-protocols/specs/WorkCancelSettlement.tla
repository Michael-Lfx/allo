------------------------ MODULE WorkCancelSettlement ------------------------
(*
 * Formal model of Flowy 1.8 four-layer work execution, deferred-terminal
 * settlement, cancellation ownership, and crash recovery.
 *
 * Source code mapped 1-to-1 at commit 401937cf0:
 *   - flowy18_wip/crates/flowy-agent-core/src/acceptance.rs
 *       AcceptanceQueue::{take, bind, complete, release, give_up, cancel,
 *                         release_uncommitted_leases_except}
 *   - flowy18_wip/crates/flowy-agent-core/src/engine/session_ledger.rs
 *       Engine::settle_deferred_error_cancel
 *   - flowy18_wip/crates/flowy-agent-core/src/engine/turn_runner.rs
 *       Engine::{request_cancel, settle_cancelled_run, run_prepared}
 *   - flowy18_wip/crates/flowy-agent/src/handle/work/work_pool.rs
 *       WorkPoolCoordinator::{claim_slot_for_task, settle_task_status,
 *                             reconcile_running_task_status,
 *                             reconcile_orphaned_running_rows}
 *       WorkSlotLease::release_slot_after_sqlite_settled
 *   - flowy18_wip/crates/flowy-agent/src/handle/work/work_queue_sync.rs
 *       claim_target_work_in_tx, settle_work_status_in_store,
 *       reconcile_running_status_in_store, reconcile_orphaned_running_in_store
 *   - flowy18_wip/crates/flowy-agent/src/handle/work/lifecycle_runner.rs
 *       AgentRuntime::{cancel_session_locked, cancel_receipt_locked,
 *                      await_fast_cancel_settle}
 *   - flowy18_wip/crates/flowy-agent/src/handle/submit.rs
 *       DeferredTerminalGuard (monotonic turn_generation), persist_index on turn start,
 *       post-turn claim/slot/router settlement
 *   - flowy18_wip/crates/flowy-agent/src/handle/mod.rs
 *       DeferredTerminalSlot, HostState::flush_deferred_terminal_status_for_generation
 *   - flowy18_wip/crates/flowy-agent/src/handle/observer.rs
 *       UiObserver::{finished, stop_settled, stop_settled_waiting_for_user, finish_session_settle},
 *       persist_index_with_status, persist_index, import_engine_sessions, live_status
 *   - flowy18_wip/crates/flowy-agent/src/handle/queue/effect_settlement.rs
 *       AgentRuntime::{has_owned_claim, finish_accepted_if_owned}
 *   - flowy18_wip/crates/flowy-agent/src/handle/boot.rs
 *       cold-boot index.json hydration, import_engine_sessions, persist_index repair
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    MaxAttempts,
    MaxCrashes

Sessions == {"router", "worker"}
Receipts == {"r1", "r2"}
Slots == {1, 2}
Subs == {"sub1", "sub2"}

Role(s) == IF s = "router" THEN "Router" ELSE "Worker"

(* observer.rs:3270-3280 live_status(TurnState) *)
LiveStatusOf(st) ==
    IF st \in {"Running", "Stopping", "Stopped"} THEN "Stopped" ELSE st

VARIABLES
    (* --- Layer 1: AcceptanceQueue durable JSONL journal --- *)
    queueState,        \* [Receipts -> {"Queued", "Running", "Retrying", "Completed", "Dead", "Cancelled"}]
    rcptHint,          \* [Receipts -> Sessions] immutable session_hint set on accept
    rcptAttempts,      \* [Receipts -> 0..MaxAttempts]
    rcptBoundSession,  \* [Receipts -> Sessions \cup {"None"}] target_session_id (set only by bind)
    rcptBoundSub,      \* [Receipts -> Subs \cup {"None"}] submission_id (set only by bind)

    (* --- Layer 2: WorkPoolCoordinator memory slots & SQLite work_queue --- *)
    sqlStatus,         \* [Receipts -> {"Queued", "Running", "Completed", "Failed", "Cancelled"}]
    sqlSlot,           \* [Receipts -> Slots \cup {0}] (0 = NULL / unassigned)
    memSlot,           \* [Slots -> Receipts \cup {"None"}]

    (* --- Layer 3: Engine durable session ledger & RunFence --- *)
    engineTurn,        \* [Sessions -> {"Idle", "Running", "Stopping", "Stopped", "Completed", "Error", "WaitingForUser"}]
    engineActive,      \* [Sessions -> BOOLEAN] RunFence::is_active
    engineCancelling,  \* [Sessions -> BOOLEAN] RunFence::is_cancelling
    parkedCard,        \* [Sessions -> BOOLEAN] !record.pending_cards.is_empty()
    latestSub,         \* [Sessions -> Subs \cup {"None"}] latest_session_submission_id
    subOutcome,        \* [Sessions -> {"None", "Completed", "Failed", "Aborted"}]

    (* --- Layer 4: HostState live memory, UI index.json cache & spawned turn task --- *)
    liveStatus,        \* [Sessions -> {"Idle", "Running", "Stopping", "Stopped", "Completed", "Error", "WaitingForUser"}]
    indexStatus,       \* [Sessions -> {"Idle", "Running", "Stopping", "Stopped", "Completed", "Error", "WaitingForUser"}] persisted sessions/index.json
    indexSyncPending,  \* [Sessions -> BOOLEAN] crash window in cancel_session_locked between L280/L337 and persist_index L382
    deferredTerminal,  \* [Sessions -> {"None", "Armed", "Completed", "Error", "Stopped"}] (keyed by DeferredTerminalSlot.generation in Rust)
    activeClaimSess,   \* [Receipts -> Sessions \cup {"None"}]
    activeClaimSub,    \* [Receipts -> Subs \cup {"None"}]
    activeDispatchRcpt,\* [Sessions -> Receipts \cup {"None"}]
    turnPhase,         \* [Sessions -> {"Idle", "Executing", "PostTurnClaim", "PostTurnSlot", "PostTurnGuard"}]
    turnRcpt,          \* [Sessions -> Receipts \cup {"None"}]
    turnSub,           \* [Sessions -> Subs \cup {"None"}]
    turnSlot,          \* [Sessions -> Slots \cup {0}]
    turnOutcome,       \* [Sessions -> {"None", "Completed", "Error", "Aborted"}]
    turnSqliteSettled, \* [Sessions -> BOOLEAN]

    (* --- Verification / ghost trackers & bounds --- *)
    cancelledTurn,     \* [Sessions -> BOOLEAN] user cancelled current turn on session s
    rcptEverCancelled, \* [Receipts -> BOOLEAN] monotonic once Cancelled
    ownershipViolation,\* BOOLEAN (tripped if stale/foreign receipt cancels or settles wrong turn)
    nextSubIdx,        \* 0..2 (allocates "sub1", then "sub2")
    crashes            \* 0..MaxCrashes

vars == <<
    queueState, rcptHint, rcptAttempts, rcptBoundSession, rcptBoundSub,
    sqlStatus, sqlSlot, memSlot,
    engineTurn, engineActive, engineCancelling, parkedCard, latestSub, subOutcome,
    liveStatus, indexStatus, indexSyncPending, deferredTerminal, activeClaimSess, activeClaimSub, activeDispatchRcpt,
    turnPhase, turnRcpt, turnSub, turnSlot, turnOutcome, turnSqliteSettled,
    cancelledTurn, rcptEverCancelled, ownershipViolation, nextSubIdx, crashes
>>

(* Helper: next submission identifier *)
SubOfIdx(i) == IF i = 1 THEN "sub1" ELSE "sub2"

(* Whether session s is currently busy from HostState / Engine viewpoint *)
IsBusyStatus(st) == st \in {"Running", "Stopping"}

(* Two initial receipt-hint topologies:
 *   1. Cross-session: r1 -> router (with parked card), r2 -> worker
 *   2. Same-session siblings: r1 -> worker, r2 -> worker (tests PR #694 ownership guard) *)
Init ==
    /\ rcptHint \in {
            [r1 |-> "router", r2 |-> "worker"],
            [r1 |-> "worker", r2 |-> "worker"]
       }
    /\ queueState = [r \in Receipts |-> "Queued"]
    /\ rcptAttempts = [r \in Receipts |-> 0]
    /\ rcptBoundSession = [r \in Receipts |-> "None"]
    /\ rcptBoundSub = [r \in Receipts |-> "None"]
    /\ sqlStatus = [r \in Receipts |-> "Queued"]
    /\ sqlSlot = [r \in Receipts |-> 0]
    /\ memSlot = [sl \in Slots |-> "None"]
    /\ engineTurn = [s \in Sessions |-> IF s = "router" THEN "WaitingForUser" ELSE "Idle"]
    /\ engineActive = [s \in Sessions |-> FALSE]
    /\ engineCancelling = [s \in Sessions |-> FALSE]
    /\ parkedCard = [s \in Sessions |-> s = "router"]
    /\ latestSub = [s \in Sessions |-> "None"]
    /\ subOutcome = [s \in Sessions |-> "None"]
    /\ liveStatus = [s \in Sessions |-> IF s = "router" THEN "WaitingForUser" ELSE "Idle"]
    /\ indexStatus = [s \in Sessions |-> IF s = "router" THEN "WaitingForUser" ELSE "Idle"]
    /\ indexSyncPending = [s \in Sessions |-> FALSE]
    /\ deferredTerminal = [s \in Sessions |-> "None"]
    /\ activeClaimSess = [r \in Receipts |-> "None"]
    /\ activeClaimSub = [r \in Receipts |-> "None"]
    /\ activeDispatchRcpt = [s \in Sessions |-> "None"]
    /\ turnPhase = [s \in Sessions |-> "Idle"]
    /\ turnRcpt = [s \in Sessions |-> "None"]
    /\ turnSub = [s \in Sessions |-> "None"]
    /\ turnSlot = [s \in Sessions |-> 0]
    /\ turnOutcome = [s \in Sessions |-> "None"]
    /\ turnSqliteSettled = [s \in Sessions |-> FALSE]
    /\ cancelledTurn = [s \in Sessions |-> FALSE]
    /\ rcptEverCancelled = [r \in Receipts |-> FALSE]
    /\ ownershipViolation = FALSE
    /\ nextSubIdx = 0
    /\ crashes = 0

(* --------------------------------------------------------------------------
 * 1. Claiming a slot + receipt and starting a turn (work_pool.rs + submit.rs)
 * -------------------------------------------------------------------------- *)

(* Canonical free slot picker to avoid permutation bloat across identical slots *)
FirstFreeSlot ==
    IF memSlot[1] = "None" THEN 1
    ELSE IF memSlot[2] = "None" THEN 2
    ELSE 0

(* Reserve memSlot -> mark SQLite Running -> take+bind AcceptanceQueue -> start Engine/Host turn *)
ClaimAndStartTurn(r) ==
    /\ LET s == rcptHint[r]
           sl == FirstFreeSlot
       IN /\ sl \in Slots
          /\ nextSubIdx < 2
          /\ queueState[r] \in {"Queued", "Retrying"}
          /\ rcptAttempts[r] < MaxAttempts
          /\ sqlStatus[r] = "Queued"
          /\ ~IsBusyStatus(liveStatus[s])
          /\ ~engineActive[s]
          /\ turnPhase[s] = "Idle"
          /\ deferredTerminal[s] = "None"
          /\ \A sx \in Sessions : ~indexSyncPending[sx]
          /\ LET sub == SubOfIdx(nextSubIdx + 1)
             IN /\ nextSubIdx' = nextSubIdx + 1
                /\ memSlot' = [memSlot EXCEPT ![sl] = r]
                /\ sqlStatus' = [sqlStatus EXCEPT ![r] = "Running"]
                /\ sqlSlot' = [sqlSlot EXCEPT ![r] = sl]
                /\ queueState' = [queueState EXCEPT ![r] = "Running"]
                /\ rcptAttempts' = [rcptAttempts EXCEPT ![r] = @ + 1]
                /\ rcptBoundSession' = [rcptBoundSession EXCEPT ![r] = s]
                /\ rcptBoundSub' = [rcptBoundSub EXCEPT ![r] = sub]
                /\ engineActive' = [engineActive EXCEPT ![s] = TRUE]
                /\ engineCancelling' = [engineCancelling EXCEPT ![s] = FALSE]
                /\ engineTurn' = [engineTurn EXCEPT ![s] = "Running"]
                /\ latestSub' = [latestSub EXCEPT ![s] = sub]
                /\ subOutcome' = [subOutcome EXCEPT ![s] = "None"]
                /\ liveStatus' = [liveStatus EXCEPT ![s] = "Running"]
                /\ indexStatus' = [indexStatus EXCEPT ![s] = "Running"]
                /\ deferredTerminal' = [deferredTerminal EXCEPT ![s] = "Armed"]
                /\ activeClaimSess' = [activeClaimSess EXCEPT ![r] = s]
                /\ activeClaimSub' = [activeClaimSub EXCEPT ![r] = sub]
                /\ activeDispatchRcpt' = [activeDispatchRcpt EXCEPT ![s] = r]
                /\ turnPhase' = [turnPhase EXCEPT ![s] = "Executing"]
                /\ turnRcpt' = [turnRcpt EXCEPT ![s] = r]
                /\ turnSub' = [turnSub EXCEPT ![s] = sub]
                /\ turnSlot' = [turnSlot EXCEPT ![s] = sl]
                /\ turnOutcome' = [turnOutcome EXCEPT ![s] = "None"]
                /\ turnSqliteSettled' = [turnSqliteSettled EXCEPT ![s] = FALSE]
                /\ cancelledTurn' = [cancelledTurn EXCEPT ![s] = FALSE]
    /\ UNCHANGED <<rcptHint, parkedCard, indexSyncPending, rcptEverCancelled, ownershipViolation, crashes>>

(* Sibling receipt claimed while target session is already busy -> immediately released
 * WITHOUT binding target_session_id (card_and_session_guards.rs:1900-1911). *)
BounceUnboundReceipt(r) ==
    /\ \A sx \in Sessions : ~indexSyncPending[sx]
    /\ LET s == rcptHint[r]
       IN /\ queueState[r] = "Queued"
          /\ rcptAttempts[r] = 0
          /\ (IsBusyStatus(liveStatus[s]) \/ engineActive[s])
          /\ queueState' = [queueState EXCEPT ![r] = "Retrying"]
          /\ rcptAttempts' = [rcptAttempts EXCEPT ![r] = 1]
    /\ UNCHANGED <<
        rcptHint, rcptBoundSession, rcptBoundSub, sqlStatus, sqlSlot, memSlot,
        engineTurn, engineActive, engineCancelling, parkedCard, latestSub, subOutcome,
        liveStatus, indexStatus, indexSyncPending, deferredTerminal, activeClaimSess, activeClaimSub, activeDispatchRcpt,
        turnPhase, turnRcpt, turnSub, turnSlot, turnOutcome, turnSqliteSettled,
        cancelledTurn, rcptEverCancelled, ownershipViolation, nextSubIdx, crashes
       >>

(* --------------------------------------------------------------------------
 * 2. Engine turn termination & UiObserver staging (turn_runner.rs + observer.rs)
 * -------------------------------------------------------------------------- *)

(* Engine::run_prepared -> LoopOutcome::Completed (turn_runner.rs:814-838, 948-971)
 * + UiObserver::finished (observer.rs:564, 804-838):
 * finish_session_settle eagerly persists Completed to index.json BEFORE deferring. *)
EngineFinishCompleted(s) ==
    /\ turnPhase[s] = "Executing"
    /\ engineActive[s]
    /\ ~engineCancelling[s]
    /\ LET durableNext == IF Role(s) = "Router" /\ parkedCard[s]
                          THEN "WaitingForUser"
                          ELSE "Completed"
       IN /\ engineTurn' = [engineTurn EXCEPT ![s] = durableNext]
          /\ subOutcome' = [subOutcome EXCEPT ![s] = "Completed"]
          /\ indexStatus' = [indexStatus EXCEPT ![s] = "Completed"]
          /\ IF deferredTerminal[s] /= "None"
             THEN /\ deferredTerminal' = [deferredTerminal EXCEPT ![s] = "Completed"]
                  /\ UNCHANGED liveStatus
             ELSE /\ liveStatus' = [liveStatus EXCEPT ![s] = "Completed"]
                  /\ UNCHANGED deferredTerminal
          /\ engineActive' = [engineActive EXCEPT ![s] = FALSE]
          /\ turnPhase' = [turnPhase EXCEPT ![s] = "PostTurnClaim"]
          /\ turnOutcome' = [turnOutcome EXCEPT ![s] = "Completed"]
    /\ UNCHANGED <<
        queueState, rcptHint, rcptAttempts, rcptBoundSession, rcptBoundSub,
        sqlStatus, sqlSlot, memSlot, engineCancelling, parkedCard, latestSub,
        indexSyncPending, activeClaimSess, activeClaimSub, activeDispatchRcpt,
        turnRcpt, turnSub, turnSlot, turnSqliteSettled,
        cancelledTurn, rcptEverCancelled, ownershipViolation, nextSubIdx, crashes
       >>

(* Engine::run_prepared -> Err / LoopOutcome::Failed (turn_runner.rs:868-888, 972-985)
 * + UiObserver::finished (observer.rs:581, 804-838):
 * finish_session_settle eagerly persists Error to index.json while DeferredTerminalGuard is armed. *)
EngineFinishError(s) ==
    /\ turnPhase[s] = "Executing"
    /\ engineActive[s]
    /\ ~engineCancelling[s]
    /\ engineTurn' = [engineTurn EXCEPT ![s] = "Error"]
    /\ subOutcome' = [subOutcome EXCEPT ![s] = "Failed"]
    /\ indexStatus' = [indexStatus EXCEPT ![s] = "Error"]
    /\ IF deferredTerminal[s] /= "None"
       THEN /\ deferredTerminal' = [deferredTerminal EXCEPT ![s] = "Error"]
            /\ UNCHANGED liveStatus
       ELSE /\ liveStatus' = [liveStatus EXCEPT ![s] = "Error"]
            /\ UNCHANGED deferredTerminal
    /\ engineActive' = [engineActive EXCEPT ![s] = FALSE]
    /\ turnPhase' = [turnPhase EXCEPT ![s] = "PostTurnClaim"]
    /\ turnOutcome' = [turnOutcome EXCEPT ![s] = "Error"]
    /\ UNCHANGED <<
        queueState, rcptHint, rcptAttempts, rcptBoundSession, rcptBoundSub,
        sqlStatus, sqlSlot, memSlot, engineCancelling, parkedCard, latestSub,
        indexSyncPending, activeClaimSess, activeClaimSub, activeDispatchRcpt,
        turnRcpt, turnSub, turnSlot, turnSqliteSettled,
        cancelledTurn, rcptEverCancelled, ownershipViolation, nextSubIdx, crashes
       >>

(* Engine::settle_cancelled_run (turn_runner.rs:181-223) when RunFence was cancelled
 * mid-turn + UiObserver::{stop_settled, stop_settled_waiting_for_user} (observer.rs:656-666, 742-838).
 *
 * Wave 2.9A fix: `cancelled_terminal_status(record)` preserves `WaitingForUser`
 * when `record.role == Router && !record.pending_cards.is_empty()`, otherwise
 * persists `TurnState::Stopped`. *)
EngineSettleCancelled(s) ==
    /\ turnPhase[s] = "Executing"
    /\ engineActive[s]
    /\ engineCancelling[s]
    /\ LET durableNext == IF Role(s) = "Router" /\ parkedCard[s]
                          THEN "WaitingForUser"
                          ELSE "Stopped"
       IN /\ engineTurn' = [engineTurn EXCEPT ![s] = durableNext]
          /\ subOutcome' = [subOutcome EXCEPT ![s] = IF @ = "None" THEN "Aborted" ELSE @]
          /\ indexStatus' = [indexStatus EXCEPT ![s] = durableNext]
          /\ IF durableNext = "WaitingForUser"
             THEN /\ deferredTerminal' = [deferredTerminal EXCEPT ![s] = "None"]
                  /\ liveStatus' = [liveStatus EXCEPT ![s] = "WaitingForUser"]
             ELSE IF deferredTerminal[s] /= "None"
                  THEN /\ deferredTerminal' = [deferredTerminal EXCEPT ![s] = "Stopped"]
                       /\ UNCHANGED liveStatus
                  ELSE /\ liveStatus' = [liveStatus EXCEPT ![s] = "Stopped"]
                       /\ UNCHANGED deferredTerminal
    /\ engineActive' = [engineActive EXCEPT ![s] = FALSE]
    /\ engineCancelling' = [engineCancelling EXCEPT ![s] = FALSE]
    /\ turnPhase' = [turnPhase EXCEPT ![s] = "PostTurnClaim"]
    /\ turnOutcome' = [turnOutcome EXCEPT ![s] = "Aborted"]
    /\ UNCHANGED <<
        queueState, rcptHint, rcptAttempts, rcptBoundSession, rcptBoundSub,
        sqlStatus, sqlSlot, memSlot, parkedCard, latestSub,
        indexSyncPending, activeClaimSess, activeClaimSub, activeDispatchRcpt,
        turnRcpt, turnSub, turnSlot, turnSqliteSettled,
        cancelledTurn, rcptEverCancelled, ownershipViolation, nextSubIdx, crashes
       >>

(* AgentRuntime::await_fast_cancel_settle (lifecycle_runner.rs:201-247)
 * Runs outside `_dispatch` after `cancel_session_locked` finishes; syncs both
 * `liveStatus` and `index.json` (`persist_index` L240) to `WaitingForUser` or `Stopped`. *)
AwaitFastCancelSettle(s) ==
    /\ \A sx \in Sessions : ~indexSyncPending[sx]
    /\ ~engineActive[s]
    /\ liveStatus[s] = "Stopping"
    /\ LET nextLive == IF engineTurn[s] = "WaitingForUser" THEN "WaitingForUser" ELSE "Stopped"
       IN /\ liveStatus' = [liveStatus EXCEPT ![s] = nextLive]
          /\ indexStatus' = [indexStatus EXCEPT ![s] = nextLive]
    /\ UNCHANGED <<
        queueState, rcptHint, rcptAttempts, rcptBoundSession, rcptBoundSub,
        sqlStatus, sqlSlot, memSlot,
        engineTurn, engineActive, engineCancelling, parkedCard, latestSub, subOutcome,
        indexSyncPending, deferredTerminal, activeClaimSess, activeClaimSub, activeDispatchRcpt,
        turnPhase, turnRcpt, turnSub, turnSlot, turnOutcome, turnSqliteSettled,
        cancelledTurn, rcptEverCancelled, ownershipViolation, nextSubIdx, crashes
       >>

(* --------------------------------------------------------------------------
 * 3. Post-turn settlement: claim -> SQLite/slot -> DeferredTerminalGuard::drop
 *    (submit.rs:2239-2296, 2439-2456; effect_settlement.rs:73-421; mod.rs:581-625)
 * -------------------------------------------------------------------------- *)

PostTurnFinishAccepted(s) ==
    /\ turnPhase[s] = "PostTurnClaim"
    /\ LET owned == { r \in Receipts : activeClaimSess[r] = s /\ activeClaimSub[r] = turnSub[s] }
       IN IF owned /= {}
          THEN LET r == CHOOSE x \in owned : TRUE
                   isCompleted == (turnOutcome[s] = "Completed")
                   isAborted == (turnOutcome[s] = "Aborted")
                   gaveUp == (~isCompleted /\ ~isAborted /\ rcptAttempts[r] >= MaxAttempts)
                   applied == (queueState[r] = "Running")
               IN /\ activeClaimSess' = [activeClaimSess EXCEPT ![r] = "None"]
                  /\ activeClaimSub' = [activeClaimSub EXCEPT ![r] = "None"]
                  /\ IF applied
                     THEN /\ queueState' = [queueState EXCEPT ![r] =
                                IF isCompleted THEN "Completed"
                                ELSE IF gaveUp THEN "Dead"
                                ELSE "Retrying"]
                          /\ sqlStatus' = [sqlStatus EXCEPT ![r] =
                                IF isCompleted THEN "Completed"
                                ELSE IF isAborted THEN "Cancelled"
                                ELSE IF gaveUp THEN "Failed"
                                ELSE "Queued"]
                          /\ sqlSlot' = [sqlSlot EXCEPT ![r] = 0]
                          /\ turnSqliteSettled' = [turnSqliteSettled EXCEPT ![s] = TRUE]
                     ELSE /\ UNCHANGED <<queueState, sqlStatus, sqlSlot, turnSqliteSettled>>
                  /\ turnPhase' = [turnPhase EXCEPT ![s] = "PostTurnSlot"]
          ELSE /\ turnPhase' = [turnPhase EXCEPT ![s] = "PostTurnSlot"]
               /\ UNCHANGED <<activeClaimSess, activeClaimSub, queueState, sqlStatus, sqlSlot, turnSqliteSettled>>
    /\ UNCHANGED <<
        rcptHint, rcptAttempts, rcptBoundSession, rcptBoundSub, memSlot,
        engineTurn, engineActive, engineCancelling, parkedCard, latestSub, subOutcome,
        liveStatus, indexStatus, indexSyncPending, deferredTerminal, activeDispatchRcpt,
        turnRcpt, turnSub, turnSlot, turnOutcome,
        cancelledTurn, rcptEverCancelled, ownershipViolation, nextSubIdx, crashes
       >>

(* Fallback reconcile_running_task_status + release_slot_after_sqlite_settled
 * (submit.rs:2282-2296; work_pool.rs:270-277, 619-632) *)
PostTurnReleaseSlot(s) ==
    /\ turnPhase[s] = "PostTurnSlot"
    /\ LET r == turnRcpt[s]
           sl == turnSlot[s]
       IN /\ IF ~turnSqliteSettled[s] /\ r /= "None" /\ sqlStatus[r] = "Running"
             THEN /\ sqlStatus' = [sqlStatus EXCEPT ![r] =
                        IF turnOutcome[s] = "Completed" THEN "Completed" ELSE "Failed"]
                  /\ sqlSlot' = [sqlSlot EXCEPT ![r] = 0]
             ELSE UNCHANGED <<sqlStatus, sqlSlot>>
          /\ memSlot' = IF sl \in Slots /\ memSlot[sl] = r
                        THEN [memSlot EXCEPT ![sl] = "None"]
                        ELSE memSlot
          /\ turnPhase' = [turnPhase EXCEPT ![s] = "PostTurnGuard"]
    /\ UNCHANGED <<
        queueState, rcptHint, rcptAttempts, rcptBoundSession, rcptBoundSub,
        engineTurn, engineActive, engineCancelling, parkedCard, latestSub, subOutcome,
        liveStatus, indexStatus, indexSyncPending, deferredTerminal, activeClaimSess, activeClaimSub, activeDispatchRcpt,
        turnRcpt, turnSub, turnSlot, turnOutcome, turnSqliteSettled,
        cancelledTurn, rcptEverCancelled, ownershipViolation, nextSubIdx, crashes
       >>

(* DeferredTerminalGuard::drop -> flush_deferred_terminal_status_for_generation (mod.rs:650-700)
 * + post-drop Router WaitingForUser sync (submit.rs:2530-2554). *)
FlushDeferredGuard(s) ==
    /\ turnPhase[s] = "PostTurnGuard"
    /\ LET staged == deferredTerminal[s]
           afterFlush ==
                IF staged \in {"Completed", "Error", "Stopped"} /\ liveStatus[s] /= "Stopped"
                THEN staged
                ELSE liveStatus[s]
           afterRouterSync ==
                IF Role(s) = "Router" /\ parkedCard[s] /\ engineTurn[s] = "WaitingForUser"
                   /\ ~IsBusyStatus(afterFlush)
                THEN "WaitingForUser"
                ELSE afterFlush
       IN /\ deferredTerminal' = [deferredTerminal EXCEPT ![s] = "None"]
          /\ liveStatus' = [liveStatus EXCEPT ![s] = afterRouterSync]
          /\ turnPhase' = [turnPhase EXCEPT ![s] = "Idle"]
          /\ turnRcpt' = [turnRcpt EXCEPT ![s] = "None"]
          /\ turnSub' = [turnSub EXCEPT ![s] = "None"]
          /\ turnSlot' = [turnSlot EXCEPT ![s] = 0]
          /\ turnOutcome' = [turnOutcome EXCEPT ![s] = "None"]
          /\ turnSqliteSettled' = [turnSqliteSettled EXCEPT ![s] = FALSE]
    /\ UNCHANGED <<
        queueState, rcptHint, rcptAttempts, rcptBoundSession, rcptBoundSub,
        sqlStatus, sqlSlot, memSlot,
        engineTurn, engineActive, engineCancelling, parkedCard, latestSub, subOutcome,
        indexStatus, indexSyncPending, activeClaimSess, activeClaimSub, activeDispatchRcpt,
        cancelledTurn, rcptEverCancelled, ownershipViolation, nextSubIdx, crashes
       >>

(* --------------------------------------------------------------------------
 * 4. Cancellation (lifecycle_runner.rs:243-504 + session_ledger.rs:294-351)
 * -------------------------------------------------------------------------- *)

(* Operator encoding exact cancel_session_locked(s) body *)
DoCancelSession(s, extraCancelRcpts) ==
    LET liveBusy == IsBusyStatus(liveStatus[s])
        liveStopping == (liveStatus[s] = "Stopping")
        engBusy == IsBusyStatus(engineTurn[s]) \/ engineActive[s]
        alreadySettled ==
            \/ liveStopping
            \/ engineCancelling[s]
            \/ (~liveBusy /\ ~engBusy)
            \/ (~engBusy /\ deferredTerminal[s] = "Completed")
        stillReaping == engineActive[s]
        matchingClaims == { r \in Receipts : activeClaimSess[r] = s }
        toCancel == (matchingClaims \cup extraCancelRcpts)
        canCancel(r) == queueState[r] \notin {"Completed", "Dead", "Cancelled"}
    IN IF alreadySettled
       THEN /\ queueState' = [r \in Receipts |->
                    IF r \in extraCancelRcpts /\ canCancel(r) THEN "Cancelled" ELSE queueState[r]]
            /\ rcptEverCancelled' = [r \in Receipts |->
                    rcptEverCancelled[r] \/ (r \in extraCancelRcpts /\ canCancel(r))]
            /\ sqlStatus' = [r \in Receipts |->
                    IF r \in extraCancelRcpts /\ canCancel(r) THEN "Cancelled" ELSE sqlStatus[r]]
            /\ sqlSlot' = [r \in Receipts |->
                    IF r \in extraCancelRcpts /\ canCancel(r) THEN 0 ELSE sqlSlot[r]]
            /\ UNCHANGED <<
                engineTurn, engineCancelling, subOutcome, liveStatus, indexStatus, indexSyncPending,
                deferredTerminal, activeClaimSess, activeClaimSub, cancelledTurn
               >>
       ELSE IF stillReaping
       THEN /\ engineCancelling' = [engineCancelling EXCEPT ![s] = TRUE]
            /\ engineTurn' = [engineTurn EXCEPT ![s] = IF IsBusyStatus(@) THEN "Stopping" ELSE @]
            /\ liveStatus' = [liveStatus EXCEPT ![s] = IF IsBusyStatus(@) THEN "Stopping" ELSE @]
            /\ subOutcome' = [subOutcome EXCEPT ![s] = IF IsBusyStatus(engineTurn[s]) /\ @ = "None" THEN "Aborted" ELSE @]
            /\ activeClaimSess' = [r \in Receipts |-> IF r \in matchingClaims THEN "None" ELSE activeClaimSess[r]]
            /\ activeClaimSub' = [r \in Receipts |-> IF r \in matchingClaims THEN "None" ELSE activeClaimSub[r]]
            /\ queueState' = [r \in Receipts |-> IF r \in toCancel /\ canCancel(r) THEN "Cancelled" ELSE queueState[r]]
            /\ rcptEverCancelled' = [r \in Receipts |-> rcptEverCancelled[r] \/ (r \in toCancel /\ canCancel(r))]
            /\ sqlStatus' = [r \in Receipts |-> IF r \in toCancel /\ canCancel(r) THEN "Cancelled" ELSE sqlStatus[r]]
            /\ sqlSlot' = [r \in Receipts |-> IF r \in toCancel /\ canCancel(r) THEN 0 ELSE sqlSlot[r]]
            /\ cancelledTurn' = [cancelledTurn EXCEPT ![s] = TRUE]
            /\ indexSyncPending' = [indexSyncPending EXCEPT ![s] = TRUE]
            /\ UNCHANGED <<indexStatus, deferredTerminal>>
       ELSE (* ~stillReaping: deferred-terminal window or non-fence busy record.
             * lifecycle_runner.rs:337 persists history.json (engineTurn) BEFORE
             * lifecycle_runner.rs:382 persists index.json (PersistCancelIndex). *)
            LET transitionedToStopped == liveBusy
                removeDef == deferredTerminal[s] \in {"Armed", "Error", "Stopped"}
                deferredErrorSettle == transitionedToStopped /\ engineTurn[s] = "Error"
                nonFenceBusyCancel == IsBusyStatus(engineTurn[s])
                settledStatus ==
                    IF deferredErrorSettle \/ nonFenceBusyCancel
                    THEN IF Role(s) = "Router" /\ parkedCard[s] THEN "WaitingForUser" ELSE "Stopped"
                    ELSE engineTurn[s]
                nextLive ==
                    IF settledStatus = "WaitingForUser"
                    THEN "WaitingForUser"
                    ELSE IF transitionedToStopped THEN "Stopped"
                    ELSE liveStatus[s]
            IN /\ engineTurn' = [engineTurn EXCEPT ![s] = settledStatus]
               /\ liveStatus' = [liveStatus EXCEPT ![s] = nextLive]
               /\ deferredTerminal' = [deferredTerminal EXCEPT ![s] = IF removeDef THEN "None" ELSE @]
               /\ subOutcome' = [subOutcome EXCEPT ![s] =
                    IF deferredErrorSettle /\ @ \in {"None", "Failed"} THEN "Aborted"
                    ELSE IF IsBusyStatus(engineTurn[s]) /\ @ = "None" THEN "Aborted"
                    ELSE @]
               /\ activeClaimSess' = [r \in Receipts |-> IF r \in matchingClaims THEN "None" ELSE activeClaimSess[r]]
               /\ activeClaimSub' = [r \in Receipts |-> IF r \in matchingClaims THEN "None" ELSE activeClaimSub[r]]
               /\ queueState' = [r \in Receipts |-> IF r \in toCancel /\ canCancel(r) THEN "Cancelled" ELSE queueState[r]]
               /\ rcptEverCancelled' = [r \in Receipts |-> rcptEverCancelled[r] \/ (r \in toCancel /\ canCancel(r))]
               /\ sqlStatus' = [r \in Receipts |-> IF r \in toCancel /\ canCancel(r) THEN "Cancelled" ELSE sqlStatus[r]]
               /\ sqlSlot' = [r \in Receipts |-> IF r \in toCancel /\ canCancel(r) THEN 0 ELSE sqlSlot[r]]
               /\ cancelledTurn' = [cancelledTurn EXCEPT ![s] = TRUE]
               /\ indexSyncPending' = [indexSyncPending EXCEPT ![s] = TRUE]
               /\ UNCHANGED <<engineCancelling, indexStatus>>

CancelSession(s) ==
    /\ \A sx \in Sessions : ~indexSyncPending[sx]
    /\ (IsBusyStatus(liveStatus[s]) \/ IsBusyStatus(engineTurn[s]) \/ engineActive[s])
    /\ ~engineCancelling[s]
    /\ liveStatus[s] /= "Stopping"
    /\ DoCancelSession(s, {})
    /\ UNCHANGED <<
        rcptHint, rcptAttempts, rcptBoundSession, rcptBoundSub, memSlot,
        engineActive, parkedCard, latestSub, activeDispatchRcpt,
        turnPhase, turnRcpt, turnSub, turnSlot, turnOutcome, turnSqliteSettled,
        ownershipViolation, nextSubIdx, crashes
       >>

(* lifecycle_runner.rs:382 persist_index(&self.state) after history.json cancel settlement. *)
PersistCancelIndex(s) ==
    /\ indexSyncPending[s]
    /\ indexStatus' = [indexStatus EXCEPT ![s] = liveStatus[s]]
    /\ indexSyncPending' = [indexSyncPending EXCEPT ![s] = FALSE]
    /\ UNCHANGED <<
        queueState, rcptHint, rcptAttempts, rcptBoundSession, rcptBoundSub,
        sqlStatus, sqlSlot, memSlot,
        engineTurn, engineActive, engineCancelling, parkedCard, latestSub, subOutcome,
        liveStatus, deferredTerminal, activeClaimSess, activeClaimSub, activeDispatchRcpt,
        turnPhase, turnRcpt, turnSub, turnSlot, turnOutcome, turnSqliteSettled,
        cancelledTurn, rcptEverCancelled, ownershipViolation, nextSubIdx, crashes
       >>

(* Independent ground-truth specification of when a non-active receipt `r`
 * legitimately owns session `sid`'s deferred-error turn and may settle `sid`. *)
ReceiptLegitimatelyOwnsSession(r, sid) ==
    /\ sid /= "None"
    /\ rcptAttempts[r] > 0
    /\ rcptBoundSession[r] = sid
    /\ ~\E r2 \in Receipts : activeClaimSess[r2] = sid
    /\ ~engineActive[sid]
    /\ deferredTerminal[sid] \in {"Armed", "Error", "Stopped"}
    /\ ~(rcptBoundSub[r] /= "None" /\ latestSub[sid] /= "None" /\ rcptBoundSub[r] /= latestSub[sid])
    /\ (activeDispatchRcpt[sid] = r \/ (rcptBoundSub[r] /= "None" /\ rcptBoundSub[r] = latestSub[sid]))

(* AgentRuntime::cancel_receipt_locked (lifecycle_runner.rs:410-504)
 * with PR #694's exact 6-predicate ownership guard. *)
CancelReceipt(r) ==
    /\ \A sx \in Sessions : ~indexSyncPending[sx]
    /\ queueState[r] \notin {"Completed", "Dead", "Cancelled"}
    /\ IF activeClaimSess[r] /= "None"
       THEN /\ DoCancelSession(activeClaimSess[r], {r})
            /\ ownershipViolation' = (ownershipViolation \/ (rcptBoundSession[r] /= activeClaimSess[r]))
       ELSE LET sid == rcptBoundSession[r]
                hasOtherClaim == (sid /= "None") /\ (\E r2 \in Receipts : activeClaimSess[r2] = sid)
                inDeferredErrorWindow ==
                    (sid /= "None") /\ (deferredTerminal[sid] \in {"Armed", "Error", "Stopped"})
                subConflicts ==
                    (sid /= "None") /\ (rcptBoundSub[r] /= "None") /\ (latestSub[sid] /= "None")
                    /\ (rcptBoundSub[r] /= latestSub[sid])
                activeDispatchMatches == (sid /= "None") /\ (activeDispatchRcpt[sid] = r)
                subMatches == (sid /= "None") /\ (rcptBoundSub[r] /= "None") /\ (rcptBoundSub[r] = latestSub[sid])
                guardHolds ==
                    /\ rcptAttempts[r] > 0
                    /\ sid /= "None"
                    /\ ~hasOtherClaim
                    /\ ~engineActive[sid]
                    /\ inDeferredErrorWindow
                    /\ ~subConflicts
                    /\ (activeDispatchMatches \/ subMatches)
            IN IF guardHolds
               THEN /\ DoCancelSession(sid, {r})
                    /\ ownershipViolation' = (ownershipViolation \/ ~ReceiptLegitimatelyOwnsSession(r, sid))
               ELSE /\ queueState' = [queueState EXCEPT ![r] = "Cancelled"]
                    /\ rcptEverCancelled' = [rcptEverCancelled EXCEPT ![r] = TRUE]
                    /\ sqlStatus' = [sqlStatus EXCEPT ![r] = "Cancelled"]
                    /\ sqlSlot' = [sqlSlot EXCEPT ![r] = 0]
                    /\ UNCHANGED <<
                        engineTurn, engineCancelling, subOutcome, liveStatus, indexStatus, indexSyncPending,
                        deferredTerminal, activeClaimSess, activeClaimSub, cancelledTurn, ownershipViolation
                       >>
    /\ UNCHANGED <<
        rcptHint, rcptAttempts, rcptBoundSession, rcptBoundSub, memSlot,
        engineActive, parkedCard, latestSub, activeDispatchRcpt,
        turnPhase, turnRcpt, turnSub, turnSlot, turnOutcome, turnSqliteSettled,
        nextSubIdx, crashes
       >>

(* --------------------------------------------------------------------------
 * 5. Cold crash & restart (boot.rs:305, 437-439, 490-498, 806-818; observer.rs:1937-1994)
 * -------------------------------------------------------------------------- *)

ColdCrashAndRestart ==
    /\ crashes < MaxCrashes
    /\ nextSubIdx > 0
    /\ crashes' = crashes + 1
    /\ memSlot' = [sl \in Slots |-> "None"]
    /\ activeClaimSess' = [r \in Receipts |-> "None"]
    /\ activeClaimSub' = [r \in Receipts |-> "None"]
    /\ deferredTerminal' = [s \in Sessions |-> "None"]
    /\ indexSyncPending' = [s \in Sessions |-> FALSE]
    /\ engineActive' = [s \in Sessions |-> FALSE]
    /\ engineCancelling' = [s \in Sessions |-> FALSE]
    /\ turnPhase' = [s \in Sessions |-> "Idle"]
    /\ turnRcpt' = [s \in Sessions |-> "None"]
    /\ turnSub' = [s \in Sessions |-> "None"]
    /\ turnSlot' = [s \in Sessions |-> 0]
    /\ turnOutcome' = [s \in Sessions |-> "None"]
    /\ turnSqliteSettled' = [s \in Sessions |-> FALSE]
    /\ LET waitingSessions == { s \in Sessions : engineTurn[s] = "WaitingForUser" \/ parkedCard[s] }
           (* release_uncommitted_leases_except (acceptance.rs:1187-1226) *)
           nextQueue == [r \in Receipts |->
                IF queueState[r] = "Running"
                   /\ (IF rcptBoundSession[r] /= "None" THEN rcptBoundSession[r] ELSE rcptHint[r]) \notin waitingSessions
                THEN "Retrying"
                ELSE queueState[r]]
           (* reconcile_orphaned_running_rows (boot.rs:806-818 + work_queue_sync.rs:216-239) *)
           nextSqlStatus == [r \in Receipts |->
                IF sqlStatus[r] = "Running"
                THEN IF nextQueue[r] \in {"Queued", "Retrying", "Running"} THEN "Queued" ELSE "Failed"
                ELSE sqlStatus[r]]
           (* boot.rs:305 loads persisted index.json (`indexStatus`) normalizing busy -> Stopped,
            * then import_engine_sessions (observer.rs:1937-1994) + restore_existing_history_with_replies
            * (observer.rs:2255-2337) reconciles against authoritative history.json (`engineTurn`).
            * PR-3B fix reconciles durable Stopped (closing the crash window between
            * lifecycle_runner.rs:337 and L382) and stale-Error Completed without clobbering
            * host-only DeliveryFailed (outside model). *)
           nextLive == [s \in Sessions |->
                LET idx == LiveStatusOf(indexStatus[s])
                    dur == engineTurn[s]
                IN IF dur = "WaitingForUser" THEN "WaitingForUser"
                   ELSE IF dur = "Error" THEN "Error"
                   ELSE IF dur = "Stopped" THEN "Stopped"
                   ELSE IF dur = "Completed" /\ idx \in {"Stopped", "WaitingForUser", "Error"} THEN "Completed"
                   ELSE idx]
       IN /\ queueState' = nextQueue
          /\ sqlStatus' = nextSqlStatus
          /\ sqlSlot' = [r \in Receipts |-> IF sqlStatus[r] = "Running" THEN 0 ELSE sqlSlot[r]]
          /\ liveStatus' = nextLive
          /\ indexStatus' = nextLive
    /\ UNCHANGED <<
        rcptHint, rcptAttempts, rcptBoundSession, rcptBoundSub,
        engineTurn, parkedCard, latestSub, subOutcome, activeDispatchRcpt,
        cancelledTurn, rcptEverCancelled, ownershipViolation, nextSubIdx
       >>

(* Terminal no-op so TLC NoDeadlock holds cleanly in settled end states. *)
Done ==
    /\ \A s \in Sessions : turnPhase[s] = "Idle" /\ deferredTerminal[s] = "None" /\ ~engineActive[s] /\ ~indexSyncPending[s]
    /\ UNCHANGED vars

Next ==
    \/ \E r \in Receipts : ClaimAndStartTurn(r)
    \/ \E r \in Receipts : BounceUnboundReceipt(r)
    \/ \E s \in Sessions : EngineFinishCompleted(s)
    \/ \E s \in Sessions : EngineFinishError(s)
    \/ \E s \in Sessions : EngineSettleCancelled(s)
    \/ \E s \in Sessions : AwaitFastCancelSettle(s)
    \/ \E s \in Sessions : PostTurnFinishAccepted(s)
    \/ \E s \in Sessions : PostTurnReleaseSlot(s)
    \/ \E s \in Sessions : FlushDeferredGuard(s)
    \/ \E s \in Sessions : CancelSession(s)
    \/ \E s \in Sessions : PersistCancelIndex(s)
    \/ \E r \in Receipts : CancelReceipt(r)
    \/ ColdCrashAndRestart
    \/ Done

Spec == Init /\ [][Next]_vars

(* ==========================================================================
 * INVARIANTS (must never be weakened)
 * ========================================================================== *)

(* 1. SQLite running slots are always backed by matching in-memory WorkPool slots,
 *    never double-booked, and never leaked once all turns finish. *)
SlotSyncInvariant ==
    /\ \A r \in Receipts :
        sqlStatus[r] = "Running" => (sqlSlot[r] \in Slots /\ memSlot[sqlSlot[r]] = r)
    /\ \A r1, r2 \in Receipts :
        (sqlStatus[r1] = "Running" /\ sqlStatus[r2] = "Running" /\ sqlSlot[r1] = sqlSlot[r2])
        => r1 = r2
    /\ \A sl1, sl2 \in Slots :
        (memSlot[sl1] /= "None" /\ memSlot[sl1] = memSlot[sl2]) => sl1 = sl2
    /\ (\A s \in Sessions : turnPhase[s] = "Idle") =>
        (/\ \A sl \in Slots : memSlot[sl] = "None"
         /\ \A r \in Receipts : sqlStatus[r] /= "Running")

(* 2. Cancelled receipts never resurrect, and cancelled settled sessions are never
 *    overwritten back to Error, Completed, or Running by late guard drop / finish. *)
CancelNotResurrected ==
    /\ \A r \in Receipts :
        rcptEverCancelled[r] => (queueState[r] = "Cancelled" /\ sqlStatus[r] = "Cancelled")
    /\ \A s \in Sessions :
        (cancelledTurn[s] /\ ~engineActive[s] /\ liveStatus[s] /= "Stopping") =>
            (liveStatus[s] \notin {"Error", "Completed", "Running"}
             /\ engineTurn[s] \notin {"Error", "Completed", "Running"})

(* 3. Once deferred terminal status is flushed and execution is idle, live.status
 *    strictly matches durable Engine.TurnState (no bounce across cold restart). *)
DurableLiveAgreement ==
    \A s \in Sessions :
        (deferredTerminal[s] = "None" /\ ~engineActive[s] /\ turnPhase[s] = "Idle"
         /\ ~IsBusyStatus(liveStatus[s]) /\ ~IsBusyStatus(engineTurn[s])) =>
            liveStatus[s] = engineTurn[s]

(* 4. Parked Router pending_cards are never silently cleared, and cancelling a
 *    Router turn with parked cards preserves WaitingForUser in both live and durable state. *)
ParkedCardPreserved ==
    /\ parkedCard["router"]
    /\ (cancelledTurn["router"] /\ ~engineActive["router"]
        /\ deferredTerminal["router"] = "None" /\ turnPhase["router"] = "Idle"
        /\ ~IsBusyStatus(liveStatus["router"]) /\ ~IsBusyStatus(engineTurn["router"])) =>
            (engineTurn["router"] = "WaitingForUser" /\ liveStatus["router"] = "WaitingForUser")

(* 5. Stale, unbound, unattempted, or cross-session receipts never cancel or settle
 *    another turn's session. *)
ReceiptOwnershipIsolation ==
    ~ownershipViolation

=============================================================================
