--------------------------- MODULE CasRollbackWal ---------------------------
(*
 * Formal model of Flowy 1.8 CAS content-addressed backup store, isolated
 * rollback quota ledger, 5-step crash-resumable RollbackExecutor, and
 * WAL-bound verification freshness.
 *
 * Source code mapped 1-to-1 at commit 401937cf0:
 *   - flowy18_wip/crates/flowy-agent-store/src/cas_store.rs
 *       CasStore::{store_bytes, backup_file, commit_staged, release_ref,
 *                   release_rollback_pin, collect_garbage}
 *   - flowy18_wip/crates/flowy-agent-store/src/rollback_executor.rs
 *       RollbackExecutor::{record_prepared_mutation, commit_mutation,
 *                         abort_prepared_mutation, plan_rollback,
 *                         prepare_step, apply_wal_step,
 *                         restore_from_cas_atomic, execute_next_step,
 *                         resume_incomplete_plans}
 *   - flowy18_wip/crates/flowy-agent-store/src/sqlite_runtime/short_write_tx.rs
 *       ShortWriteTx::reserve_quota_bytes
 *   - flowy18_wip/crates/flowy-agent-store/src/sqlite_runtime/wal_verify_tx.rs
 *       ShortWriteTx::append_mutation_wal
 *   - flowy18_wip/crates/flowy-agent/src/verify/report_binding.rs
 *       bind_and_persist_report, verify_report_freshness
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    MaxCrashes

(* Two workspace files and their content digests (1 byte-unit each). *)
Files == {"f1", "f2"}
CasDigests == {"d1", "d2"}

FileOf(seq) == IF seq = 1 THEN "f1" ELSE "f2"
OrigDigest(f) == IF f = "f1" THEN "d1" ELSE "d2"
MutatedDigest(seq) == IF seq = 1 THEN "m1" ELSE "m2"

RegularLimit == 2
RollbackReserve == 2

VARIABLES
    (* --- Disk state (survives crashes) --- *)
    disk,              \* [Files -> {"d1", "d2", "m1", "m2", "ext"}]
    casBlob,           \* [CasDigests -> BOOLEAN] .flowy/cas/<sha256> exists on disk

    (* --- Durable SQLite: cas_objects + quota_ledger --- *)
    casPresent,        \* [CasDigests -> BOOLEAN] row exists in cas_objects
    casRef,            \* [CasDigests -> 0..3] ref_count
    casPinned,         \* [CasDigests -> BOOLEAN] pinned_for_rollback
    usedRegular,       \* 0..RegularLimit (used_regular_bytes)
    usedRollback,      \* 0..RollbackReserve (used_rollback_bytes)

    (* --- Durable SQLite: mutation_wal (bounded at 2 entries for 1 task) --- *)
    walLen,            \* 0..2
    walState,          \* [1..2 -> {"None", "Prepared", "Committed", "RolledBack", "Failed"}]
    walAfter,          \* [1..2 -> {"None", "m1", "m2"}]

    (* --- Durable SQLite: rollback_plans --- *)
    planState,         \* {"None", "Planned", "InProgress", "Completed", "Failed"}
    planCurrent,       \* 0..2 (current_wal_seq)
    planTarget,        \* 0..2 (target_wal_seq, 0 = undo all)

    (* --- Durable SQLite: verify_reports + evaluated FreshnessVerdict --- *)
    reportBoundSeq,    \* 0..2 (0 = no report bound yet)
    reportDigest,      \* {"None", "m1", "m2"}
    reportStale,       \* BOOLEAN (stale_reason_json IS NOT NULL)
    verifyVerdict,     \* {"None", "Fresh", "Stale"}

    (* --- Volatile process state (wiped on crash) --- *)
    casIoLock,         \* {"Free", "Gc", "ReleasePin"}
    gcPendingUnlink,   \* SUBSET CasDigests (SQLite deleted, disk unlink pending)
    prepBackedUp,      \* 0..2 (record_prepared_mutation: CAS pinned before WAL append)
    rbPhase,           \* {"Idle", "Verified", "Staged", "Renamed", "ReadyCommit"}
    rbTmpDigest,       \* {"None", "d1", "d2"}

    (* --- Bounded scenario counters --- *)
    regularStored,     \* BOOLEAN (exercised Regular -> RollbackPinned promotion on "d1")
    regularReleased,   \* BOOLEAN
    tampered,          \* BOOLEAN (at most 1 external tamper)
    crashes            \* 0..MaxCrashes

vars == <<
    disk, casBlob, casPresent, casRef, casPinned, usedRegular, usedRollback,
    walLen, walState, walAfter, planState, planCurrent, planTarget,
    reportBoundSeq, reportDigest, reportStale, verifyVerdict,
    casIoLock, gcPendingUnlink, prepBackedUp, rbPhase, rbTmpDigest,
    regularStored, regularReleased, tampered, crashes
>>

SumBytes(S) == Cardinality(S)

RegularRows == { d \in CasDigests : casPresent[d] /\ ~casPinned[d] }
RollbackRows == { d \in CasDigests : casPresent[d] /\ casPinned[d] }

(* Latest non-Failed WAL sequence (matches report_binding.rs:481-485). *)
LatestNonFailedSeq ==
    IF walLen >= 2 /\ walState[2] /= "Failed" THEN 2
    ELSE IF walLen >= 1 /\ walState[1] /= "Failed" THEN 1
    ELSE 0

(* Whether digest d is still referenced by a live WAL/backup needing rollback protection. *)
DigestProtectedByTask(d) ==
    \/ (prepBackedUp > 0 /\ OrigDigest(FileOf(prepBackedUp)) = d)
    \/ (\E k \in 1..2 :
            k <= walLen
            /\ OrigDigest(FileOf(k)) = d
            /\ walState[k] \in {"Prepared", "Committed"}
            /\ planState \notin {"Completed", "Failed"})

Init ==
    /\ disk = [f \in Files |-> OrigDigest(f)]
    /\ casBlob = [d \in CasDigests |-> FALSE]
    /\ casPresent = [d \in CasDigests |-> FALSE]
    /\ casRef = [d \in CasDigests |-> 0]
    /\ casPinned = [d \in CasDigests |-> FALSE]
    /\ usedRegular = 0
    /\ usedRollback = 0
    /\ walLen = 0
    /\ walState = [k \in 1..2 |-> "None"]
    /\ walAfter = [k \in 1..2 |-> "None"]
    /\ planState = "None"
    /\ planCurrent = 0
    /\ planTarget = 0
    /\ reportBoundSeq = 0
    /\ reportDigest = "None"
    /\ reportStale = FALSE
    /\ verifyVerdict = "None"
    /\ casIoLock = "Free"
    /\ gcPendingUnlink = {}
    /\ prepBackedUp = 0
    /\ rbPhase = "Idle"
    /\ rbTmpDigest = "None"
    /\ regularStored = FALSE
    /\ regularReleased = FALSE
    /\ tampered = FALSE
    /\ crashes = 0

(* --------------------------------------------------------------------------
 * 1. Regular CAS store / release & two-phase GC (cas_store.rs)
 * -------------------------------------------------------------------------- *)

(* CasStore::store_bytes("d1", Regular): under cas_io_lock publishes blob then commits SQLite. *)
StoreRegularD1 ==
    /\ casIoLock = "Free"
    /\ ~regularStored
    /\ planState = "None"
    /\ IF casPresent["d1"]
       THEN /\ casBlob' = [casBlob EXCEPT !["d1"] = TRUE]
            /\ casRef' = [casRef EXCEPT !["d1"] = @ + 1]
            /\ UNCHANGED <<casPresent, casPinned, usedRegular, usedRollback>>
       ELSE /\ usedRegular + 1 <= RegularLimit
            /\ casBlob' = [casBlob EXCEPT !["d1"] = TRUE]
            /\ casPresent' = [casPresent EXCEPT !["d1"] = TRUE]
            /\ casRef' = [casRef EXCEPT !["d1"] = 1]
            /\ casPinned' = [casPinned EXCEPT !["d1"] = FALSE]
            /\ usedRegular' = usedRegular + 1
            /\ UNCHANGED usedRollback
    /\ regularStored' = TRUE
    /\ UNCHANGED <<
        disk, walLen, walState, walAfter, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict,
        casIoLock, gcPendingUnlink, prepBackedUp, rbPhase, rbTmpDigest,
        regularReleased, tampered, crashes
       >>

(* CasStore::release_ref("d1"): short SQLite tx only; no cas_io_lock, no disk unlink. *)
ReleaseRegularRefD1 ==
    /\ regularStored
    /\ ~regularReleased
    /\ casPresent["d1"]
    /\ casRef["d1"] > 0
    /\ casRef' = [casRef EXCEPT !["d1"] = @ - 1]
    /\ regularReleased' = TRUE
    /\ UNCHANGED <<
        disk, casBlob, casPresent, casPinned, usedRegular, usedRollback,
        walLen, walState, walAfter, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict,
        casIoLock, gcPendingUnlink, prepBackedUp, rbPhase, rbTmpDigest,
        regularStored, tampered, crashes
       >>

(* CasStore::collect_garbage Phase 1 (cas_store.rs:230-272):
 * acquires cas_io_lock, deletes all ref_count = 0 rows + decrements quota atomically. *)
GcBeginDelete ==
    /\ casIoLock = "Free"
    /\ LET unref == { d \in CasDigests : casPresent[d] /\ casRef[d] = 0 }
           regFreed == { d \in unref : ~casPinned[d] }
           rbFreed == { d \in unref : casPinned[d] }
       IN /\ unref /= {}
          /\ casIoLock' = "Gc"
          /\ gcPendingUnlink' = unref
          /\ casPresent' = [d \in CasDigests |-> IF d \in unref THEN FALSE ELSE casPresent[d]]
          /\ casPinned' = [d \in CasDigests |-> IF d \in unref THEN FALSE ELSE casPinned[d]]
          /\ usedRegular' = usedRegular - SumBytes(regFreed)
          /\ usedRollback' = usedRollback - SumBytes(rbFreed)
    /\ UNCHANGED <<
        disk, casBlob, casRef, walLen, walState, walAfter, planState,
        planCurrent, planTarget, reportBoundSeq, reportDigest, reportStale,
        verifyVerdict, prepBackedUp, rbPhase, rbTmpDigest,
        regularStored, regularReleased, tampered, crashes
       >>

(* CasStore::collect_garbage Phase 2 (cas_store.rs:273-277):
 * under the same cas_io_lock, vacates & unlinks deleted blobs on disk, then releases lock. *)
GcFinishUnlink ==
    /\ casIoLock = "Gc"
    /\ casBlob' = [d \in CasDigests |-> IF d \in gcPendingUnlink THEN FALSE ELSE casBlob[d]]
    /\ gcPendingUnlink' = {}
    /\ casIoLock' = "Free"
    /\ UNCHANGED <<
        disk, casPresent, casRef, casPinned, usedRegular, usedRollback,
        walLen, walState, walAfter, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict,
        prepBackedUp, rbPhase, rbTmpDigest,
        regularStored, regularReleased, tampered, crashes
       >>

(* CasStore::release_rollback_pin (cas_store.rs:206-227) after rollback plan finishes:
 * under cas_io_lock decrements ref_count; if pin && next == 0 deletes row + quota before unlink. *)
ReleaseRollbackPinBegin(d) ==
    /\ casIoLock = "Free"
    /\ planState \in {"Completed", "Failed"}
    /\ ~DigestProtectedByTask(d)
    /\ casPresent[d]
    /\ casPinned[d]
    /\ casRef[d] > 0
    /\ LET nextRef == casRef[d] - 1
       IN IF nextRef = 0
          THEN /\ casIoLock' = "ReleasePin"
               /\ gcPendingUnlink' = {d}
               /\ casPresent' = [casPresent EXCEPT ![d] = FALSE]
               /\ casRef' = [casRef EXCEPT ![d] = 0]
               /\ casPinned' = [casPinned EXCEPT ![d] = FALSE]
               /\ usedRollback' = usedRollback - 1
          ELSE /\ casRef' = [casRef EXCEPT ![d] = nextRef]
               /\ UNCHANGED <<casIoLock, gcPendingUnlink, casPresent, casPinned, usedRollback>>
    /\ UNCHANGED <<
        disk, casBlob, usedRegular, walLen, walState, walAfter, planState,
        planCurrent, planTarget, reportBoundSeq, reportDigest, reportStale,
        verifyVerdict, prepBackedUp, rbPhase, rbTmpDigest,
        regularStored, regularReleased, tampered, crashes
       >>

ReleaseRollbackPinUnlink ==
    /\ casIoLock = "ReleasePin"
    /\ casBlob' = [d \in CasDigests |-> IF d \in gcPendingUnlink THEN FALSE ELSE casBlob[d]]
    /\ gcPendingUnlink' = {}
    /\ casIoLock' = "Free"
    /\ UNCHANGED <<
        disk, casPresent, casRef, casPinned, usedRegular, usedRollback,
        walLen, walState, walAfter, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict,
        prepBackedUp, rbPhase, rbTmpDigest,
        regularStored, regularReleased, tampered, crashes
       >>

(* --------------------------------------------------------------------------
 * 2. Forward guarded mutation + WAL-bound verification (rollback_executor.rs,
 *    mutation_guard.rs, report_binding.rs)
 * -------------------------------------------------------------------------- *)

(* record_prepared_mutation Part 1 (rollback_executor.rs:179-184 + cas_store.rs:281-339):
 * backs up target file to CAS with RollbackPinned (promoting Regular if already present). *)
PrepareMutationBackup ==
    /\ casIoLock = "Free"
    /\ planState = "None"
    /\ prepBackedUp = 0
    /\ walLen < 2
    /\ IF walLen = 0 THEN TRUE ELSE walState[walLen] \in {"Committed", "Failed"}
    /\ LET nextSeq == walLen + 1
           f == FileOf(nextSeq)
           d == OrigDigest(f)
       IN /\ disk[f] = d
          /\ IF casPresent[d]
             THEN IF casPinned[d]
                  THEN /\ casBlob' = [casBlob EXCEPT ![d] = TRUE]
                       /\ casRef' = [casRef EXCEPT ![d] = @ + 1]
                       /\ UNCHANGED <<casPresent, casPinned, usedRegular, usedRollback>>
                  ELSE /\ usedRollback + 1 <= RollbackReserve
                       /\ casBlob' = [casBlob EXCEPT ![d] = TRUE]
                       /\ casRef' = [casRef EXCEPT ![d] = @ + 1]
                       /\ casPinned' = [casPinned EXCEPT ![d] = TRUE]
                       /\ usedRegular' = usedRegular - 1
                       /\ usedRollback' = usedRollback + 1
                       /\ UNCHANGED casPresent
             ELSE /\ usedRollback + 1 <= RollbackReserve
                  /\ casBlob' = [casBlob EXCEPT ![d] = TRUE]
                  /\ casPresent' = [casPresent EXCEPT ![d] = TRUE]
                  /\ casRef' = [casRef EXCEPT ![d] = 1]
                  /\ casPinned' = [casPinned EXCEPT ![d] = TRUE]
                  /\ usedRollback' = usedRollback + 1
                  /\ UNCHANGED usedRegular
          /\ prepBackedUp' = nextSeq
    /\ UNCHANGED <<
        disk, walLen, walState, walAfter, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict,
        casIoLock, gcPendingUnlink, rbPhase, rbTmpDigest,
        regularStored, regularReleased, tampered, crashes
       >>

(* record_prepared_mutation Part 2 (rollback_executor.rs:187-201 + wal_verify_tx.rs:26-119):
 * appends Prepared WAL entry and invalidates older fresh verify reports atomically. *)
PrepareMutationWal ==
    /\ planState = "None"
    /\ prepBackedUp = walLen + 1
    /\ LET nextSeq == prepBackedUp
       IN /\ walLen' = nextSeq
          /\ walState' = [walState EXCEPT ![nextSeq] = "Prepared"]
          /\ walAfter' = [walAfter EXCEPT ![nextSeq] = "None"]
          /\ IF reportBoundSeq > 0 /\ reportBoundSeq < nextSeq /\ ~reportStale
             THEN /\ reportStale' = TRUE
                  /\ verifyVerdict' = IF verifyVerdict = "Fresh" THEN "Stale" ELSE verifyVerdict
             ELSE UNCHANGED <<reportStale, verifyVerdict>>
          /\ prepBackedUp' = 0
    /\ UNCHANGED <<
        disk, casBlob, casPresent, casRef, casPinned, usedRegular, usedRollback,
        planState, planCurrent, planTarget, reportBoundSeq, reportDigest,
        casIoLock, gcPendingUnlink, rbPhase, rbTmpDigest,
        regularStored, regularReleased, tampered, crashes
       >>

(* Tool writes mutated bytes to workspace target file on disk (outside SQLite). *)
WriteTargetDisk ==
    /\ planState = "None"
    /\ walLen > 0
    /\ walState[walLen] = "Prepared"
    /\ LET f == FileOf(walLen)
           m == MutatedDigest(walLen)
       IN /\ disk[f] = OrigDigest(f)
          /\ disk' = [disk EXCEPT ![f] = m]
    /\ UNCHANGED <<
        casBlob, casPresent, casRef, casPinned, usedRegular, usedRollback,
        walLen, walState, walAfter, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict,
        casIoLock, gcPendingUnlink, prepBackedUp, rbPhase, rbTmpDigest,
        regularStored, regularReleased, tampered, crashes
       >>

(* RollbackExecutor::commit_mutation (rollback_executor.rs:204-221) *)
CommitMutationWal ==
    /\ planState = "None"
    /\ walLen > 0
    /\ walState[walLen] = "Prepared"
    /\ LET f == FileOf(walLen)
           m == MutatedDigest(walLen)
       IN /\ disk[f] = m
          /\ walState' = [walState EXCEPT ![walLen] = "Committed"]
          /\ walAfter' = [walAfter EXCEPT ![walLen] = m]
    /\ UNCHANGED <<
        disk, casBlob, casPresent, casRef, casPinned, usedRegular, usedRollback,
        walLen, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict,
        casIoLock, gcPendingUnlink, prepBackedUp, rbPhase, rbTmpDigest,
        regularStored, regularReleased, tampered, crashes
       >>

(* RollbackExecutor::abort_prepared_mutation (rollback_executor.rs:225-241) *)
AbortPreparedWal ==
    /\ planState = "None"
    /\ walLen > 0
    /\ walState[walLen] = "Prepared"
    /\ disk[FileOf(walLen)] = OrigDigest(FileOf(walLen))
    /\ walState' = [walState EXCEPT ![walLen] = "Failed"]
    /\ UNCHANGED <<
        disk, casBlob, casPresent, casRef, casPinned, usedRegular, usedRollback,
        walLen, walAfter, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict,
        casIoLock, gcPendingUnlink, prepBackedUp, rbPhase, rbTmpDigest,
        regularStored, regularReleased, tampered, crashes
       >>

(* bind_and_persist_report (report_binding.rs:310-375) *)
BindVerifyReport ==
    /\ planState = "None"
    /\ reportBoundSeq = 0
    /\ walLen > 0
    /\ walState[walLen] = "Committed"
    /\ disk[FileOf(walLen)] = walAfter[walLen]
    /\ reportBoundSeq' = walLen
    /\ reportDigest' = walAfter[walLen]
    /\ reportStale' = FALSE
    /\ verifyVerdict' = "Fresh"
    /\ UNCHANGED <<
        disk, casBlob, casPresent, casRef, casPinned, usedRegular, usedRollback,
        walLen, walState, walAfter, planState, planCurrent, planTarget,
        casIoLock, gcPendingUnlink, prepBackedUp, rbPhase, rbTmpDigest,
        regularStored, regularReleased, tampered, crashes
       >>

(* External tamper/corruption of a mutated workspace file outside Flowy. *)
ExternalTamper ==
    /\ ~tampered
    /\ planState \in {"None", "Planned", "InProgress"}
    /\ rbPhase = "Idle"
    /\ walLen > 0
    /\ walState[walLen] = "Committed"
    /\ LET f == FileOf(walLen)
       IN /\ disk[f] = walAfter[walLen]
          /\ disk' = [disk EXCEPT ![f] = "ext"]
          /\ tampered' = TRUE
          (* Note: verify_report_freshness has not re-run yet; clear cached verdict to None. *)
          /\ verifyVerdict' = IF verifyVerdict = "Fresh" THEN "None" ELSE verifyVerdict
    /\ UNCHANGED <<
        casBlob, casPresent, casRef, casPinned, usedRegular, usedRollback,
        walLen, walState, walAfter, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale,
        casIoLock, gcPendingUnlink, prepBackedUp, rbPhase, rbTmpDigest,
        regularStored, regularReleased, crashes
       >>

(* verify_report_freshness (report_binding.rs:461-506 + verdict.rs:93-117) *)
CheckVerifyFreshness ==
    /\ reportBoundSeq > 0
    /\ verifyVerdict /= "Stale"
    /\ LET f == FileOf(reportBoundSeq)
           drifted == reportStale
                      \/ disk[f] /= reportDigest
                      \/ LatestNonFailedSeq > reportBoundSeq
       IN IF drifted
          THEN /\ reportStale' = TRUE
               /\ verifyVerdict' = "Stale"
          ELSE /\ verifyVerdict' = "Fresh"
               /\ UNCHANGED reportStale
    /\ UNCHANGED <<
        disk, casBlob, casPresent, casRef, casPinned, usedRegular, usedRollback,
        walLen, walState, walAfter, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest,
        casIoLock, gcPendingUnlink, prepBackedUp, rbPhase, rbTmpDigest,
        regularStored, regularReleased, tampered, crashes
       >>

(* --------------------------------------------------------------------------
 * 3. Five-step crash-resumable RollbackExecutor (rollback_executor.rs)
 * -------------------------------------------------------------------------- *)

(* Step 1: plan_rollback(task_id, target=0) (rollback_executor.rs:244-279) *)
RollbackStep1_Plan ==
    /\ planState = "None"
    /\ prepBackedUp = 0
    /\ walLen > 0
    /\ planState' = "Planned"
    /\ planCurrent' = walLen
    /\ planTarget' = 0
    /\ rbPhase' = "Idle"
    /\ UNCHANGED <<
        disk, casBlob, casPresent, casRef, casPinned, usedRegular, usedRollback,
        walLen, walState, walAfter, reportBoundSeq, reportDigest, reportStale,
        verifyVerdict, casIoLock, gcPendingUnlink, prepBackedUp, rbTmpDigest,
        regularStored, regularReleased, tampered, crashes
       >>

(* Step 2: prepare_step + apply_wal_step digest check (rollback_executor.rs:371-434) *)
RollbackStep2_Verify ==
    /\ planState \in {"Planned", "InProgress"}
    /\ rbPhase = "Idle"
    /\ planCurrent > planTarget
    /\ LET seq == planCurrent
           f == FileOf(seq)
           before == OrigDigest(f)
           st == walState[seq]
           exp == walAfter[seq]
           obs == disk[f]
       IN CASE st = "RolledBack" ->
                /\ planState' = "InProgress"
                /\ rbPhase' = "ReadyCommit"
            [] st = "Failed" ->
                IF obs = before
                THEN /\ planState' = "InProgress"
                     /\ rbPhase' = "ReadyCommit"
                ELSE /\ planState' = "Failed"
                     /\ rbPhase' = "Idle"
            [] st = "Committed" ->
                IF obs = before
                THEN (* Already restored, e.g. crash between Step 4 and Step 5! *)
                     /\ planState' = "InProgress"
                     /\ rbPhase' = "ReadyCommit"
                ELSE IF obs = exp
                THEN /\ planState' = "InProgress"
                     /\ rbPhase' = "Verified"
                ELSE (* TargetModifiedExternally -> fail closed! *)
                     /\ planState' = "Failed"
                     /\ rbPhase' = "Idle"
            [] st = "Prepared" ->
                IF obs = before
                THEN /\ planState' = "InProgress"
                     /\ rbPhase' = "ReadyCommit"
                ELSE (* Uncommitted write or partial crash write: restore pre-image. *)
                     /\ planState' = "InProgress"
                     /\ rbPhase' = "Verified"
    /\ UNCHANGED <<
        disk, casBlob, casPresent, casRef, casPinned, usedRegular, usedRollback,
        walLen, walState, walAfter, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict,
        casIoLock, gcPendingUnlink, prepBackedUp, rbTmpDigest,
        regularStored, regularReleased, tampered, crashes
       >>

(* Step 3: restore_from_cas_atomic stage CAS -> same-dir .tmp (rollback_executor.rs:454-482) *)
RollbackStep3_StageTmp ==
    /\ planState = "InProgress"
    /\ rbPhase = "Verified"
    /\ LET before == OrigDigest(FileOf(planCurrent))
       IN IF casBlob[before]
          THEN /\ rbTmpDigest' = before
               /\ rbPhase' = "Staged"
               /\ UNCHANGED planState
          ELSE (* MissingCasObject -> fail closed *)
               /\ planState' = "Failed"
               /\ rbPhase' = "Idle"
               /\ rbTmpDigest' = "None"
    /\ UNCHANGED <<
        disk, casBlob, casPresent, casRef, casPinned, usedRegular, usedRollback,
        walLen, walState, walAfter, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict,
        casIoLock, gcPendingUnlink, prepBackedUp,
        regularStored, regularReleased, tampered, crashes
       >>

(* Step 4: fsync + atomic rename .tmp -> target (rollback_executor.rs:483-490) *)
RollbackStep4_AtomicRename ==
    /\ planState = "InProgress"
    /\ rbPhase = "Staged"
    /\ LET f == FileOf(planCurrent)
       IN /\ disk' = [disk EXCEPT ![f] = rbTmpDigest]
          /\ rbTmpDigest' = "None"
          /\ rbPhase' = "Renamed"
          /\ verifyVerdict' = IF reportBoundSeq > 0 /\ FileOf(reportBoundSeq) = f /\ verifyVerdict = "Fresh"
                              THEN "None"
                              ELSE verifyVerdict
    /\ UNCHANGED <<
        casBlob, casPresent, casRef, casPinned, usedRegular, usedRollback,
        walLen, walState, walAfter, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale,
        casIoLock, gcPendingUnlink, prepBackedUp,
        regularStored, regularReleased, tampered, crashes
       >>

(* Step 5: short SQLite tx marks WAL RolledBack + advances plan (rollback_executor.rs:320-331) *)
RollbackStep5_CommitWal ==
    /\ planState = "InProgress"
    /\ rbPhase \in {"Renamed", "ReadyCommit"}
    /\ LET seq == planCurrent
           nextSeq == seq - 1
           done == nextSeq <= planTarget
       IN /\ walState' = [walState EXCEPT ![seq] = "RolledBack"]
          /\ planCurrent' = nextSeq
          /\ planState' = IF done THEN "Completed" ELSE "InProgress"
          /\ rbPhase' = "Idle"
    /\ UNCHANGED <<
        disk, casBlob, casPresent, casRef, casPinned, usedRegular, usedRollback,
        walLen, walAfter, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict,
        casIoLock, gcPendingUnlink, prepBackedUp, rbTmpDigest,
        regularStored, regularReleased, tampered, crashes
       >>

(* --------------------------------------------------------------------------
 * 4. Process crash & cold reboot at ANY intermediate step
 * -------------------------------------------------------------------------- *)

ProcessCrashAndReboot ==
    /\ crashes < MaxCrashes
    /\ (casIoLock /= "Free" \/ prepBackedUp /= 0 \/ rbPhase /= "Idle"
        \/ (walLen > 0 /\ walState[walLen] = "Prepared")
        \/ planState \in {"Planned", "InProgress"})
    /\ crashes' = crashes + 1
    /\ casIoLock' = "Free"
    /\ gcPendingUnlink' = {}
    /\ prepBackedUp' = 0
    /\ rbPhase' = "Idle"
    /\ rbTmpDigest' = "None"
    /\ UNCHANGED <<
        disk, casBlob, casPresent, casRef, casPinned, usedRegular, usedRollback,
        walLen, walState, walAfter, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict,
        regularStored, regularReleased, tampered
       >>

(* Terminal no-op so TLC NoDeadlock holds cleanly in valid end states. *)
Done ==
    /\ planState \in {"Completed", "Failed"}
    /\ casIoLock = "Free"
    /\ UNCHANGED vars

Next ==
    \/ StoreRegularD1
    \/ ReleaseRegularRefD1
    \/ GcBeginDelete
    \/ GcFinishUnlink
    \/ \E d \in CasDigests : ReleaseRollbackPinBegin(d)
    \/ ReleaseRollbackPinUnlink
    \/ PrepareMutationBackup
    \/ PrepareMutationWal
    \/ WriteTargetDisk
    \/ CommitMutationWal
    \/ AbortPreparedWal
    \/ BindVerifyReport
    \/ ExternalTamper
    \/ CheckVerifyFreshness
    \/ RollbackStep1_Plan
    \/ RollbackStep2_Verify
    \/ RollbackStep3_StageTmp
    \/ RollbackStep4_AtomicRename
    \/ RollbackStep5_CommitWal
    \/ ProcessCrashAndReboot
    \/ Done

Spec == Init /\ [][Next]_vars

(* ==========================================================================
 * INVARIANTS (must never be weakened)
 * ========================================================================== *)

(* 1. Every referenced CAS row in SQLite is backed by its immutable blob on disk. *)
RefCountBackedByBlob ==
    \A d \in CasDigests :
        (casPresent[d] /\ casRef[d] > 0) => casBlob[d]

(* 2. Quota ledger equals the exact byte sum of live regular & rollback CAS rows,
 *    and regular storage never encroaches on rollback_reserve_bytes. *)
QuotaLedgerExact ==
    /\ usedRegular = SumBytes(RegularRows)
    /\ usedRollback = SumBytes(RollbackRows)
    /\ usedRegular <= RegularLimit
    /\ usedRollback <= RollbackReserve

(* 3. Completed rollback restores every file's exact pre-image and marks every
 *    WAL entry RolledBack (never marking externally tampered files Completed);
 *    and Fresh verification never holds on drifted disk bytes or newer WAL. *)
CrashResumeIdempotent ==
    /\ (planState = "Completed" =>
            /\ \A k \in 1..2 : k <= walLen => walState[k] = "RolledBack"
            /\ \A k \in 1..2 : k <= walLen => disk[FileOf(k)] = OrigDigest(FileOf(k)))
    /\ (verifyVerdict = "Fresh" =>
            /\ reportBoundSeq > 0
            /\ reportBoundSeq <= walLen
            /\ ~reportStale
            /\ disk[FileOf(reportBoundSeq)] = reportDigest
            /\ LatestNonFailedSeq <= reportBoundSeq)

=============================================================================
