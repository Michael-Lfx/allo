--------------------------- MODULE CasRollbackWal ---------------------------
(*
 * Formal model of Flowy 1.8 multi-root CAS backup
 * store, Schema v5 per-WAL rollback pin vouchers (`wal_rollback_pins`, `writer_protocol = 5`), isolated quota
 * ledger, cross-process shared-vs-exclusive writer lock (`<db>-writer.lock`),
 * post-rename abort rejection, wrong-root rollback isolation, 5-step
 * crash-resumable RollbackExecutor, tail-verified unmutated-Prepared boot
 * recovery, and WAL-bound verification freshness.
 *
 * Mapped 1-to-1 to Rust lock ordering and short-write-tx boundaries:
 *   Level 1: <db>-writer.lock (writers: shared across prepare->disk->commit/abort;
 *            boot recovery: non-blocking exclusive try_lock)
 *   Level 2: <db>-cas.lock (cas_io_lock: publish/consume/GC/cleanup_failed_publish)
 *   Level 3: SQLite conn / BEGIN IMMEDIATE short write tx
 *
 * Fault constant selects the clean model ("None") or one isolated fault injection:
 *   - "None"             : clean protocol (all 7 invariants + NoDeadlock must pass)
 *   - "NoVoucherFloor"   : Fault 1 - remove voucher-floor guard in PublicReleaseRollbackPin
 *   - "DuplicateConsume" : Fault 2 - allow duplicate consumption on already-consumed WAL step
 *   - "CrossRootUnlink"  : Fault 3 - allow cross-root unlink when vacating shared digest
 *   - "NoWriterGuard"    : Fault 4 - remove active-writer exclusion guard in BootRecover
 *   - "NoTailRecheck"    : Fault 5 - remove tail (MAX(wal_seq)) check in BootRecover
 *   - "StaleUnlink"      : Fault 6 - release cas_io_lock before unlink, racing republish
 *   - "WrongRoot"        : Bonus 7 - allow wrong-root executor to mutate plan/target
 *   - "SharedUndoLock"   : Fault 8 - allow rollback with shared lock while live writer holds lock
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    MaxCrashes,
    Fault

Roots == {"r1", "r2"}
Tasks == {"t1", "t2"}
Digests == {"d1", "d2"}
Files == {"f1", "f2", "f3"}
Scenarios == {"MultiStepVerify", "DualTaskMultiRoot", "MixedLegacy"}

NoRoot == "None"
NoDigest == "None"
NoFile == "None"
NoTask == "None"
NoVoucher == <<"None", "None">>

RegularLimit == 2
RollbackReserve == 2

(* Three orthogonal verification profiles explored exhaustively in one TLC run:
 *   1. "MultiStepVerify": t1 on r1 with up to 2 WAL entries (f1 same-file,
 *      f2 sibling, or f3 same-digest sibling for partial->full replay),
 *      post-rename abort rejection, non-tail Prepared after crash/reject,
 *      verify freshness & external tamper, Regular->RollbackPinned promotion +
 *      cap rollback cleanup, boot recovery, crash.
 *   2. "DualTaskMultiRoot": t1 on r1 + t2 on r1 (same-root shared digest)
 *      or r2 (cross-root shared digest), per-task writer crash vs live peer
 *      writer exclusion, wrong-root rollback rejection, same/cross-root
 *      Regular + GC, cap rollback, boot recovery, public release guard, crash.
 *   3. "MixedLegacy": starts with 1 unattributed pre-v4 legacy ref on ("r1", "d1"),
 *      interleaved with t1 (r1), t2 (r2), ReconcileLegacyRoot -> manual pin +
 *      PublicReleaseRollbackPin (voucher-floor guard), Regular, GC, boot recovery, crash. *)
MaxWal(t) == IF t = "t1" THEN 2 ELSE 1
OrigDigest(f) == IF f = "f2" THEN "d2" ELSE "d1"
MutatedDigest(t, seq) ==
    IF t = "t2" THEN "m1"
    ELSE IF seq = 1 THEN "d2"
    ELSE "m2"

LegacyOwner(d) == "r1"

AllWalSlots == ({"t1"} \X {1, 2}) \cup ({"t2"} \X {1})
RootDigests == Roots \X Digests

VARIABLES
    scenario,           \* immutable profile selector chosen in Init

    (* --- Disk state (survives crashes) --- *)
    disk,               \* [Files -> {"d1", "d2", "m1", "m2", "ext"}]
    casBlob,            \* [RootDigests -> BOOLEAN] <root>/.flowy/cas/<sha256>

    (* --- Durable SQLite: cas_objects + cas_object_roots + quota_ledger --- *)
    casPresent,         \* [Digests -> BOOLEAN]
    casRef,             \* [Digests -> 0..5]
    casPinned,          \* [Digests -> BOOLEAN]
    rootRowPresent,     \* [RootDigests -> BOOLEAN]
    rootRef,            \* [RootDigests -> 0..4]
    rootPin,            \* [RootDigests -> 0..3]
    usedReg,            \* 0..RegularLimit
    usedRb,             \* 0..RollbackReserve

    (* --- Durable SQLite: mutation_wal + v5 wal_rollback_pins --- *)
    taskRoot,           \* [Tasks -> Roots \cup {NoRoot}]
    walLen,             \* [Tasks -> 0..2]
    walFile,            \* [t \in Tasks |-> [1..MaxWal(t) -> Files \cup {NoFile}]]
    walBefore,          \* [t \in Tasks |-> [1..MaxWal(t) -> Digests \cup {NoDigest}]]
    walState,           \* [t \in Tasks |-> [1..MaxWal(t) -> {"None","Prepared","Committed","RolledBack","Failed"}]]
    walAfter,           \* [t \in Tasks |-> [1..MaxWal(t) -> {"None","d2","m1","m2"}]]
    walVoucher,         \* [t \in Tasks |-> [1..MaxWal(t) -> RootDigests \cup {NoVoucher}]]

    (* --- Durable SQLite: rollback_plans --- *)
    planState,          \* [Tasks -> {"None","Planned","InProgress","Completed","Failed"}]
    planCurrent,        \* [Tasks -> 0..2]
    planTarget,         \* [Tasks -> 0..1]

    (* --- Durable SQLite: verify_reports + FreshnessVerdict (scoped to t1) --- *)
    reportBoundSeq,     \* 0..2
    reportDigest,       \* {"None", "d2", "m2"}
    reportStale,        \* BOOLEAN
    verifyVerdict,      \* {"None", "Fresh", "Stale"}

    (* --- Pre-v4 legacy unattributed ref & reconciled manual pin ghost trackers --- *)
    legacyRef,          \* [Digests -> 0..1]
    manualPin,          \* [RootDigests -> 0..1]

    (* --- Volatile process & OS lock state (wiped on process crash) --- *)
    writerActive,       \* [Tasks -> BOOLEAN] holds Level-1 shared <db>-writer.lock
    casIoLock,          \* {"Free", "Gc", "ReleasePin", "Abort", "Step5", "CapRollback"}
    pendingUnlink,      \* SUBSET RootDigests (post-tx disk unlink)
    activeRbTask,       \* Tasks \cup {NoTask}
    activeRbRoot,       \* Roots \cup {NoRoot}
    rbPhase,            \* {"Idle", "Verified", "Staged", "Renamed", "ReadyCommit"}
    rbTmpDigest,        \* Digests \cup {NoDigest}

    (* --- Protocol audit trackers (always FALSE in clean model) --- *)
    bootAbortedNonTail, \* BOOLEAN: TRUE iff boot recovery auto-aborted seq < walLen[t]
    wrongRootMutated,   \* BOOLEAN: TRUE iff execRoot /= taskRoot[t] mutated plan/target

    (* --- Bounded scenario counters --- *)
    regularRoot,        \* Roots \cup {NoRoot}
    regularReleased,    \* BOOLEAN
    capRollbackDone,    \* BOOLEAN
    tampered,           \* BOOLEAN
    crashes             \* 0..MaxCrashes

vars == <<
    scenario, disk, casBlob, casPresent, casRef, casPinned, rootRowPresent,
    rootRef, rootPin, usedReg, usedRb, taskRoot, walLen, walFile, walBefore,
    walState, walAfter, walVoucher, planState, planCurrent, planTarget,
    reportBoundSeq, reportDigest, reportStale, verifyVerdict, legacyRef,
    manualPin, writerActive, casIoLock, pendingUnlink, activeRbTask,
    activeRbRoot, rbPhase, rbTmpDigest, bootAbortedNonTail, wrongRootMutated,
    regularRoot, regularReleased, capRollbackDone, tampered, crashes
>>

SumBytes(S) == Cardinality(S)

RegularRows == { d \in Digests : casPresent[d] /\ ~casPinned[d] }
RollbackRows == { d \in Digests : casPresent[d] /\ casPinned[d] }

SumRootRefs(d) == rootRef[<<"r1", d>>] + rootRef[<<"r2", d>>]

Unattributed(d) ==
    IF casRef[d] > SumRootRefs(d) THEN casRef[d] - SumRootRefs(d) ELSE 0

CountVouchers(r, d) ==
    Cardinality({ tk \in AllWalSlots : walVoucher[tk[1]][tk[2]] = <<r, d>> })

RegularRefAt(r, d) ==
    IF regularRoot = r /\ ~regularReleased /\ d = "d1" THEN 1 ELSE 0

AnyWriterActive == \E t \in Tasks : writerActive[t]

LatestNonFailedSeqFor(f) ==
    IF walLen["t1"] >= 2 /\ walFile["t1"][2] = f /\ walState["t1"][2] /= "Failed" THEN 2
    ELSE IF walLen["t1"] >= 1 /\ walFile["t1"][1] = f /\ walState["t1"][1] /= "Failed" THEN 1
    ELSE 0

UnrefRootPairs ==
    { rd \in RootDigests :
        /\ rootRowPresent[rd]
        /\ rootRef[rd] = 0
        /\ casPresent[rd[2]]
        /\ casRef[rd[2]] <= SumRootRefs(rd[2]) }

UnrefGlobalDigests(afterRootPresent) ==
    { d \in Digests :
        /\ casPresent[d]
        /\ casRef[d] = 0
        /\ \A r \in Roots : ~afterRootPresent[<<r, d>>] }

(* Shared core for CasStore::decrement_root_rollback_pin_in_tx + settle_vacated_rollback_row
 * + maybe_demote_unpinned_object_in_tx *)
DecrementRootPin(r, d, lockTag) ==
    LET rd == <<r, d>>
        nextRootRef == rootRef[rd] - 1
        nextRootPin == rootPin[rd] - 1
        nextGlobal == IF casRef[d] > 0 THEN casRef[d] - 1 ELSE 0
        unattrib == Unattributed(d)
        otherHasRow == \E r2 \in Roots \ {r} : rootRowPresent[<<r2, d>>]
        otherHasPin == \E r2 \in Roots \ {r} : rootPin[<<r2, d>>] > 0
        unlinkTargets ==
            IF Fault = "CrossRootUnlink"
            THEN { <<r2, d>> : r2 \in Roots }
            ELSE {rd}
    IN IF casPinned[d] /\ nextRootRef = 0 /\ unattrib = 0
       THEN /\ rootRowPresent' = [rootRowPresent EXCEPT ![rd] = FALSE]
            /\ rootRef' = [rootRef EXCEPT ![rd] = 0]
            /\ rootPin' = [rootPin EXCEPT ![rd] = 0]
            /\ IF nextGlobal = 0 /\ ~otherHasRow
               THEN /\ casPresent' = [casPresent EXCEPT ![d] = FALSE]
                    /\ casRef' = [casRef EXCEPT ![d] = 0]
                    /\ casPinned' = [casPinned EXCEPT ![d] = FALSE]
                    /\ usedRb' = usedRb - 1
                    /\ UNCHANGED usedReg
               ELSE IF nextGlobal > 0 /\ ~otherHasPin /\ usedReg + 1 <= RegularLimit
               THEN /\ casRef' = [casRef EXCEPT ![d] = nextGlobal]
                    /\ casPinned' = [casPinned EXCEPT ![d] = FALSE]
                    /\ usedReg' = usedReg + 1
                    /\ usedRb' = usedRb - 1
                    /\ UNCHANGED casPresent
               ELSE /\ casRef' = [casRef EXCEPT ![d] = nextGlobal]
                    /\ UNCHANGED <<casPresent, casPinned, usedReg, usedRb>>
            /\ casIoLock' = IF Fault = "StaleUnlink" THEN "Free" ELSE lockTag
            /\ pendingUnlink' =
                 IF Fault = "StaleUnlink"
                 THEN pendingUnlink \cup unlinkTargets
                 ELSE unlinkTargets
       ELSE /\ rootRef' = [rootRef EXCEPT ![rd] = nextRootRef]
            /\ rootPin' = [rootPin EXCEPT ![rd] = nextRootPin]
            /\ casRef' = [casRef EXCEPT ![d] = nextGlobal]
            /\ IF casPinned[d] /\ unattrib = 0 /\ nextGlobal > 0
                  /\ nextRootPin = 0 /\ ~otherHasPin /\ usedReg + 1 <= RegularLimit
               THEN /\ casPinned' = [casPinned EXCEPT ![d] = FALSE]
                    /\ usedReg' = usedReg + 1
                    /\ usedRb' = usedRb - 1
               ELSE UNCHANGED <<casPinned, usedReg, usedRb>>
            /\ UNCHANGED <<rootRowPresent, casPresent, casIoLock, pendingUnlink>>

(* Shared core for CasStore::consume_wal_rollback_pin_in_tx *)
ConsumeWalVoucher(t, seq, lockTag) ==
    LET v == walVoucher[t][seq]
    IN IF v = NoVoucher
       THEN IF Fault = "DuplicateConsume"
               /\ taskRoot[t] /= NoRoot
               /\ walBefore[t][seq] /= NoDigest
               /\ rootRowPresent[<<taskRoot[t], walBefore[t][seq]>>]
               /\ rootPin[<<taskRoot[t], walBefore[t][seq]>>] > 0
               /\ rootRef[<<taskRoot[t], walBefore[t][seq]>>] > 0
            THEN /\ UNCHANGED walVoucher
                 /\ DecrementRootPin(taskRoot[t], walBefore[t][seq], lockTag)
            ELSE UNCHANGED <<walVoucher, rootRowPresent, rootRef, rootPin,
                             casPresent, casRef, casPinned, usedReg, usedRb,
                             casIoLock, pendingUnlink>>
       ELSE LET r == v[1]
                d == v[2]
            IN /\ casPresent[d]
               /\ rootRowPresent[<<r, d>>]
               /\ rootPin[<<r, d>>] > 0
               /\ rootRef[<<r, d>>] > 0
               /\ walVoucher' = [walVoucher EXCEPT ![t][seq] = NoVoucher]
               /\ DecrementRootPin(r, d, lockTag)

Init ==
    \E sc \in Scenarios :
        LET hasLegacy == (sc = "MixedLegacy")
        IN /\ scenario = sc
           /\ disk = [f \in Files |-> OrigDigest(f)]
           /\ casBlob = [rd \in RootDigests |-> hasLegacy /\ rd = <<"r1", "d1">>]
           /\ casPresent = [d \in Digests |-> hasLegacy /\ d = "d1"]
           /\ casRef = [d \in Digests |-> IF hasLegacy /\ d = "d1" THEN 1 ELSE 0]
           /\ casPinned = [d \in Digests |-> hasLegacy /\ d = "d1"]
           /\ rootRowPresent = [rd \in RootDigests |-> FALSE]
           /\ rootRef = [rd \in RootDigests |-> 0]
           /\ rootPin = [rd \in RootDigests |-> 0]
           /\ usedReg = 0
           /\ usedRb = IF hasLegacy THEN 1 ELSE 0
           /\ taskRoot = [t \in Tasks |-> IF t = "t1" THEN "r1" ELSE NoRoot]
           /\ walLen = [t \in Tasks |-> 0]
           /\ walFile = [t \in Tasks |-> [k \in 1..MaxWal(t) |-> NoFile]]
           /\ walBefore = [t \in Tasks |-> [k \in 1..MaxWal(t) |-> NoDigest]]
           /\ walState = [t \in Tasks |-> [k \in 1..MaxWal(t) |-> "None"]]
           /\ walAfter = [t \in Tasks |-> [k \in 1..MaxWal(t) |-> "None"]]
           /\ walVoucher = [t \in Tasks |-> [k \in 1..MaxWal(t) |-> NoVoucher]]
           /\ planState = [t \in Tasks |-> "None"]
           /\ planCurrent = [t \in Tasks |-> 0]
           /\ planTarget = [t \in Tasks |-> 0]
           /\ reportBoundSeq = 0
           /\ reportDigest = "None"
           /\ reportStale = FALSE
           /\ verifyVerdict = "None"
           /\ legacyRef = [d \in Digests |-> IF hasLegacy /\ d = "d1" THEN 1 ELSE 0]
           /\ manualPin = [rd \in RootDigests |-> 0]
           /\ writerActive = [t \in Tasks |-> FALSE]
           /\ casIoLock = "Free"
           /\ pendingUnlink = {}
           /\ activeRbTask = NoTask
           /\ activeRbRoot = NoRoot
           /\ rbPhase = "Idle"
           /\ rbTmpDigest = NoDigest
           /\ bootAbortedNonTail = FALSE
           /\ wrongRootMutated = FALSE
           /\ regularRoot = NoRoot
           /\ regularReleased = FALSE
           /\ capRollbackDone = FALSE
           /\ tampered = FALSE
           /\ crashes = 0

(* --------------------------------------------------------------------------
 * 1. Regular CAS store/release, legacy reconciliation, public pin release,
 *    multi-root two-phase GC, and post-tx disk unlink under cas_io_lock
 * -------------------------------------------------------------------------- *)

(* CasStore::store_bytes("d1", Regular) on root r *)
StoreRegular(r) ==
    /\ casIoLock = "Free"
    /\ regularRoot = NoRoot
    /\ (scenario = "DualTaskMultiRoot" \/ r = "r1")
    /\ LET rd == <<r, "d1">>
       IN /\ casBlob' = [casBlob EXCEPT ![rd] = TRUE]
          /\ IF casPresent["d1"]
             THEN /\ casRef' = [casRef EXCEPT !["d1"] = @ + 1]
                  /\ UNCHANGED <<casPresent, casPinned, usedReg, usedRb>>
             ELSE /\ usedReg + 1 <= RegularLimit
                  /\ casPresent' = [casPresent EXCEPT !["d1"] = TRUE]
                  /\ casRef' = [casRef EXCEPT !["d1"] = 1]
                  /\ casPinned' = [casPinned EXCEPT !["d1"] = FALSE]
                  /\ usedReg' = usedReg + 1
                  /\ UNCHANGED usedRb
          /\ rootRowPresent' = [rootRowPresent EXCEPT ![rd] = TRUE]
          /\ rootRef' = [rootRef EXCEPT ![rd] = IF rootRowPresent[rd] THEN @ + 1 ELSE 1]
          /\ regularRoot' = r
    /\ UNCHANGED <<
        scenario, disk, rootPin, taskRoot, walLen, walFile, walBefore,
        walState, walAfter, walVoucher, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict, legacyRef,
        manualPin, writerActive, casIoLock, pendingUnlink, activeRbTask,
        activeRbRoot, rbPhase, rbTmpDigest, bootAbortedNonTail,
        wrongRootMutated, regularReleased, capRollbackDone, tampered, crashes
       >>

(* CasStore::release_ref("d1"): short SQLite tx only, NO cas_io_lock, NO disk unlink *)
ReleaseRegularRef ==
    /\ regularRoot /= NoRoot
    /\ ~regularReleased
    /\ LET rd == <<regularRoot, "d1">>
       IN /\ casPresent["d1"]
          /\ rootRowPresent[rd]
          /\ rootRef[rd] > rootPin[rd]
          /\ rootRef' = [rootRef EXCEPT ![rd] = @ - 1]
          /\ casRef' = [casRef EXCEPT !["d1"] = IF @ > 0 THEN @ - 1 ELSE 0]
          /\ regularReleased' = TRUE
    /\ UNCHANGED <<
        scenario, disk, casBlob, casPresent, casPinned, rootRowPresent,
        rootPin, usedReg, usedRb, taskRoot, walLen, walFile, walBefore,
        walState, walAfter, walVoucher, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict, legacyRef,
        manualPin, writerActive, casIoLock, pendingUnlink, activeRbTask,
        activeRbRoot, rbPhase, rbTmpDigest, bootAbortedNonTail,
        wrongRootMutated, regularRoot, capRollbackDone, tampered, crashes
       >>

(* CasStore::reconcile_unique_legacy_roots: attributes unique single-ref pre-v4 row *)
ReconcileLegacyRoot ==
    /\ casIoLock = "Free"
    /\ legacyRef["d1"] = 1
    /\ casPresent["d1"]
    /\ casRef["d1"] = 1
    /\ \A r \in Roots : ~rootRowPresent[<<r, "d1">>]
    /\ casBlob[<<"r1", "d1">>]
    /\ ~casBlob[<<"r2", "d1">>]
    /\ rootRowPresent' = [rootRowPresent EXCEPT ![<<"r1", "d1">>] = TRUE]
    /\ rootRef' = [rootRef EXCEPT ![<<"r1", "d1">>] = 1]
    /\ rootPin' = [rootPin EXCEPT ![<<"r1", "d1">>] = IF casPinned["d1"] THEN 1 ELSE 0]
    /\ legacyRef' = [legacyRef EXCEPT !["d1"] = 0]
    /\ manualPin' = [manualPin EXCEPT ![<<"r1", "d1">>] = IF casPinned["d1"] THEN 1 ELSE 0]
    /\ UNCHANGED <<
        scenario, disk, casBlob, casPresent, casRef, casPinned, usedReg,
        usedRb, taskRoot, walLen, walFile, walBefore, walState, walAfter,
        walVoucher, planState, planCurrent, planTarget, reportBoundSeq,
        reportDigest, reportStale, verifyVerdict, writerActive, casIoLock,
        pendingUnlink, activeRbTask, activeRbRoot, rbPhase, rbTmpDigest,
        bootAbortedNonTail, wrongRootMutated, regularRoot, regularReleased,
        capRollbackDone, tampered, crashes
       >>

(* CasStore::release_rollback_pin(r, d) with 4C-1 voucher-floor guard:
 * public callers may only release pins above active wal_rollback_pins vouchers. *)
PublicReleaseRollbackPin(r, d) ==
    /\ casIoLock = "Free"
    /\ casPresent[d]
    /\ rootRowPresent[<<r, d>>]
    /\ IF Fault = "NoVoucherFloor"
       THEN rootPin[<<r, d>>] > 0
       ELSE rootPin[<<r, d>>] > CountVouchers(r, d)
    /\ DecrementRootPin(r, d, "ReleasePin")
    /\ manualPin' = [manualPin EXCEPT ![<<r, d>>] = IF @ > 0 THEN @ - 1 ELSE 0]
    /\ UNCHANGED <<
        scenario, disk, casBlob, taskRoot, walLen, walFile, walBefore,
        walState, walAfter, walVoucher, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict, legacyRef,
        writerActive, activeRbTask, activeRbRoot, rbPhase, rbTmpDigest,
        bootAbortedNonTail, wrongRootMutated, regularRoot, regularReleased,
        capRollbackDone, tampered, crashes
       >>

(* CasStore::collect_garbage / collect_garbage_across_roots Phase 1 (SQLite tx) *)
GcAcrossRoots(gcRoots) ==
    /\ casIoLock = "Free"
    /\ (scenario /= "MultiStepVerify" \/ gcRoots = {"r1"})
    /\ LET delRoots == { rd \in UnrefRootPairs : rd[1] \in gcRoots }
           nextRootPresent ==
               [rd \in RootDigests |-> IF rd \in delRoots THEN FALSE ELSE rootRowPresent[rd]]
           delGlobal == UnrefGlobalDigests(nextRootPresent)
           regFreed == { d \in delGlobal : ~casPinned[d] }
           rbFreed == { d \in delGlobal : casPinned[d] }
           toUnlink == delRoots \cup (gcRoots \X delGlobal)
       IN /\ (delRoots /= {} \/ delGlobal /= {})
          /\ rootRowPresent' = nextRootPresent
          /\ casPresent' = [d \in Digests |-> IF d \in delGlobal THEN FALSE ELSE casPresent[d]]
          /\ casPinned' = [d \in Digests |-> IF d \in delGlobal THEN FALSE ELSE casPinned[d]]
          /\ usedReg' = usedReg - SumBytes(regFreed)
          /\ usedRb' = usedRb - SumBytes(rbFreed)
          /\ casIoLock' = IF Fault = "StaleUnlink" THEN "Free" ELSE "Gc"
          /\ pendingUnlink' =
               IF Fault = "StaleUnlink"
               THEN pendingUnlink \cup toUnlink
               ELSE toUnlink
    /\ UNCHANGED <<
        scenario, disk, casBlob, casRef, rootRef, rootPin, taskRoot, walLen,
        walFile, walBefore, walState, walAfter, walVoucher, planState,
        planCurrent, planTarget, reportBoundSeq, reportDigest, reportStale,
        verifyVerdict, legacyRef, manualPin, writerActive, activeRbTask,
        activeRbRoot, rbPhase, rbTmpDigest, bootAbortedNonTail,
        wrongRootMutated, regularRoot, regularReleased, capRollbackDone,
        tampered, crashes
       >>

(* Post-tx disk vacate & unlink under cas_io_lock (shared by GC, ReleasePin,
 * AbortPreparedWal, RollbackStep5, and 4C-1 CapRollback cleanup).
 * Under Fault="StaleUnlink", cas_io_lock was prematurely dropped so unlink may
 * fire AFTER a concurrent republish of a pending root/digest pair. *)
FinishPendingUnlink ==
    /\ (casIoLock /= "Free" \/ (Fault = "StaleUnlink" /\ pendingUnlink /= {}))
    /\ casBlob' = [rd \in RootDigests |-> IF rd \in pendingUnlink THEN FALSE ELSE casBlob[rd]]
    /\ pendingUnlink' = {}
    /\ casIoLock' = "Free"
    /\ UNCHANGED <<
        scenario, disk, casPresent, casRef, casPinned, rootRowPresent, rootRef,
        rootPin, usedReg, usedRb, taskRoot, walLen, walFile, walBefore,
        walState, walAfter, walVoucher, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict, legacyRef,
        manualPin, writerActive, activeRbTask, activeRbRoot, rbPhase,
        rbTmpDigest, bootAbortedNonTail, wrongRootMutated, regularRoot,
        regularReleased, capRollbackDone, tampered, crashes
       >>

(* --------------------------------------------------------------------------
 * 2. 4C-1/4C-2/4C-3 Writer Lifecycle:
 *    Level-1 shared writer lock -> atomic CAS backup + WAL + v5 voucher ->
 *    disk write -> commit / safe abort / drift-reject -> release writer lock
 * -------------------------------------------------------------------------- *)

(* RollbackExecutor::begin_prepared_mutation via CasStore::commit_file_backup_with_tx (writer_protocol = 5)
 * Acquires Level-1 shared <db>-writer.lock BEFORE creating Prepared WAL. *)
PrepareBackupAndWalAtomically(t, r, f) ==
    /\ casIoLock = "Free"
    /\ ~writerActive[t]
    /\ planState[t] = "None"
    /\ IF t = "t1"
       THEN /\ r = "r1"
            /\ IF walLen["t1"] = 0
               THEN f = "f1"
               ELSE /\ scenario = "MultiStepVerify"
                    /\ walLen["t1"] = 1
                    /\ \/ (walState["t1"][1] \in {"Committed", "Failed"}
                           /\ f \in {"f1", "f2", "f3"})
                       \/ (walState["t1"][1] = "Prepared"
                           /\ f = "f2")
       ELSE /\ scenario \in {"DualTaskMultiRoot", "MixedLegacy"}
            /\ walLen["t2"] = 0
            /\ IF scenario = "MixedLegacy" THEN r = "r2" ELSE r \in Roots
            /\ f = "f3"
    /\ LET nextSeq == walLen[t] + 1
           d == disk[f]
           rd == <<r, d>>
       IN /\ d \in Digests
          /\ IF casPresent[d]
             THEN IF casPinned[d]
                  THEN /\ casRef' = [casRef EXCEPT ![d] = @ + 1]
                       /\ UNCHANGED <<casPresent, casPinned, usedReg, usedRb>>
                  ELSE /\ usedRb + 1 <= RollbackReserve
                       /\ casRef' = [casRef EXCEPT ![d] = @ + 1]
                       /\ casPinned' = [casPinned EXCEPT ![d] = TRUE]
                       /\ usedReg' = usedReg - 1
                       /\ usedRb' = usedRb + 1
                       /\ UNCHANGED casPresent
             ELSE /\ usedRb + 1 <= RollbackReserve
                  /\ casPresent' = [casPresent EXCEPT ![d] = TRUE]
                  /\ casRef' = [casRef EXCEPT ![d] = 1]
                  /\ casPinned' = [casPinned EXCEPT ![d] = TRUE]
                  /\ usedRb' = usedRb + 1
                  /\ UNCHANGED usedReg
          /\ casBlob' = [casBlob EXCEPT ![rd] = TRUE]
          /\ rootRowPresent' = [rootRowPresent EXCEPT ![rd] = TRUE]
          /\ rootRef' = [rootRef EXCEPT ![rd] = IF rootRowPresent[rd] THEN @ + 1 ELSE 1]
          /\ rootPin' = [rootPin EXCEPT ![rd] = IF rootRowPresent[rd] THEN @ + 1 ELSE 1]
          /\ taskRoot' = [taskRoot EXCEPT ![t] = r]
          /\ walLen' = [walLen EXCEPT ![t] = nextSeq]
          /\ walFile' = [walFile EXCEPT ![t][nextSeq] = f]
          /\ walBefore' = [walBefore EXCEPT ![t][nextSeq] = d]
          /\ walState' = [walState EXCEPT ![t][nextSeq] = "Prepared"]
          /\ walAfter' = [walAfter EXCEPT ![t][nextSeq] = "None"]
          /\ walVoucher' = [walVoucher EXCEPT ![t][nextSeq] = rd]
          /\ writerActive' = [writerActive EXCEPT ![t] = TRUE]
          /\ IF t = "t1"
                /\ reportBoundSeq > 0
                /\ reportBoundSeq < nextSeq
                /\ walFile["t1"][reportBoundSeq] = f
                /\ ~reportStale
             THEN /\ reportStale' = TRUE
                  /\ verifyVerdict' = IF verifyVerdict = "Fresh" THEN "Stale" ELSE verifyVerdict
             ELSE UNCHANGED <<reportStale, verifyVerdict>>
    /\ UNCHANGED <<
        scenario, disk, planState, planCurrent, planTarget, reportBoundSeq,
        reportDigest, legacyRef, manualPin, casIoLock, pendingUnlink,
        activeRbTask, activeRbRoot, rbPhase, rbTmpDigest, bootAbortedNonTail,
        wrongRootMutated, regularRoot, regularReleased, capRollbackDone,
        tampered, crashes
       >>

(* 4C-1 failed single-tx rollback (e.g. 257th WAL cap / promotion quota failure):
 * SQLite rolls back CAS/roots/quota/WAL/voucher atomically; cleanup_failed_publish
 * under cas_io_lock unlinks ONLY PublishOutcome::Created when unowned locally and
 * zero unattributed legacy refs exist (incorporating WriterAndRepair safety). *)
PrepareBackupWalCapRollback ==
    /\ casIoLock = "Free"
    /\ ~capRollbackDone
    /\ ~writerActive["t1"]
    /\ planState["t1"] = "None"
    /\ (walLen["t1"] = 0 \/ (scenario = "MultiStepVerify" /\ walLen["t1"] = 1))
    /\ LET d == disk["f1"]
           rd == <<"r1", d>>
           unowned == rootRef[rd] = 0 /\ Unattributed(d) = 0 /\ CountVouchers("r1", d) = 0
       IN /\ d \in Digests
          /\ capRollbackDone' = TRUE
          /\ IF ~casBlob[rd]
             THEN /\ casBlob' = [casBlob EXCEPT ![rd] = TRUE]
                  /\ IF unowned
                     THEN /\ casIoLock' = "CapRollback"
                          /\ pendingUnlink' = {rd}
                     ELSE UNCHANGED <<casIoLock, pendingUnlink>>
             ELSE UNCHANGED <<casBlob, casIoLock, pendingUnlink>>
    /\ UNCHANGED <<
        scenario, disk, casPresent, casRef, casPinned, rootRowPresent, rootRef,
        rootPin, usedReg, usedRb, taskRoot, walLen, walFile, walBefore,
        walState, walAfter, walVoucher, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict, legacyRef,
        manualPin, writerActive, activeRbTask, activeRbRoot, rbPhase,
        rbTmpDigest, bootAbortedNonTail, wrongRootMutated, regularRoot,
        regularReleased, tampered, crashes
       >>

(* Tool writes mutated bytes to workspace target file on disk (holding Level-1 shared lock). *)
WriteTargetDisk(t) ==
    /\ writerActive[t]
    /\ planState[t] = "None"
    /\ walLen[t] > 0
    /\ LET seq == walLen[t]
           f == walFile[t][seq]
           m == MutatedDigest(t, seq)
       IN /\ walState[t][seq] = "Prepared"
          /\ disk[f] = walBefore[t][seq]
          /\ disk' = [disk EXCEPT ![f] = m]
    /\ UNCHANGED <<
        scenario, casBlob, casPresent, casRef, casPinned, rootRowPresent,
        rootRef, rootPin, usedReg, usedRb, taskRoot, walLen, walFile,
        walBefore, walState, walAfter, walVoucher, planState, planCurrent,
        planTarget, reportBoundSeq, reportDigest, reportStale, verifyVerdict,
        legacyRef, manualPin, writerActive, casIoLock, pendingUnlink,
        activeRbTask, activeRbRoot, rbPhase, rbTmpDigest, bootAbortedNonTail,
        wrongRootMutated, regularRoot, regularReleased, capRollbackDone,
        tampered, crashes
       >>

(* RollbackExecutor::commit_mutation: commits WAL then releases Level-1 shared lock. *)
CommitMutationWal(t) ==
    /\ writerActive[t]
    /\ planState[t] = "None"
    /\ walLen[t] > 0
    /\ LET seq == walLen[t]
           f == walFile[t][seq]
           m == MutatedDigest(t, seq)
       IN /\ walState[t][seq] = "Prepared"
          /\ disk[f] = m
          /\ walState' = [walState EXCEPT ![t][seq] = "Committed"]
          /\ walAfter' = [walAfter EXCEPT ![t][seq] = m]
          /\ writerActive' = [writerActive EXCEPT ![t] = FALSE]
    /\ UNCHANGED <<
        scenario, disk, casBlob, casPresent, casRef, casPinned, rootRowPresent,
        rootRef, rootPin, usedReg, usedRb, taskRoot, walLen, walFile,
        walBefore, walVoucher, planState, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict, legacyRef,
        manualPin, casIoLock, pendingUnlink, activeRbTask, activeRbRoot,
        rbPhase, rbTmpDigest, bootAbortedNonTail, wrongRootMutated,
        regularRoot, regularReleased, capRollbackDone, tampered, crashes
       >>

(* 4C-2 RollbackExecutor::abort_prepared_mutation (unmutated disk):
 * verifies disk[f] = before outside tx, then under cas_io_lock flips
 * Prepared -> Failed + consumes exact v5 voucher, releasing writer lock. *)
AbortPreparedWal(t) ==
    /\ casIoLock = "Free"
    /\ writerActive[t]
    /\ planState[t] = "None"
    /\ walLen[t] > 0
    /\ LET seq == walLen[t]
           f == walFile[t][seq]
       IN /\ walState[t][seq] = "Prepared"
          /\ disk[f] = walBefore[t][seq]
          /\ walState' = [walState EXCEPT ![t][seq] = "Failed"]
          /\ ConsumeWalVoucher(t, seq, "Abort")
          /\ writerActive' = [writerActive EXCEPT ![t] = FALSE]
    /\ UNCHANGED <<
        scenario, disk, casBlob, taskRoot, walLen, walFile, walBefore,
        walAfter, planState, planCurrent, planTarget, reportBoundSeq,
        reportDigest, reportStale, verifyVerdict, legacyRef, manualPin,
        activeRbTask, activeRbRoot, rbPhase, rbTmpDigest, bootAbortedNonTail,
        wrongRootMutated, regularRoot, regularReleased, capRollbackDone,
        tampered, crashes
       >>

(* 4C-2 post-rename failure (e.g. Unix sync_directory fails after rename):
 * disk[f] /= before, so abort_prepared_mutation MUST reject, keeping WAL
 * Prepared + v5 voucher + CAS backup intact; writer finishes failed tool call
 * and releases Level-1 shared lock so explicit rollback can still recover. *)
AbortPreparedRejectedOnDrift(t) ==
    /\ casIoLock = "Free"
    /\ writerActive[t]
    /\ planState[t] = "None"
    /\ walLen[t] > 0
    /\ LET seq == walLen[t]
           f == walFile[t][seq]
       IN /\ walState[t][seq] = "Prepared"
          /\ disk[f] /= walBefore[t][seq]
          /\ writerActive' = [writerActive EXCEPT ![t] = FALSE]
    /\ UNCHANGED <<
        scenario, disk, casBlob, casPresent, casRef, casPinned, rootRowPresent,
        rootRef, rootPin, usedReg, usedRb, taskRoot, walLen, walFile,
        walBefore, walState, walAfter, walVoucher, planState, planCurrent,
        planTarget, reportBoundSeq, reportDigest, reportStale, verifyVerdict,
        legacyRef, manualPin, casIoLock, pendingUnlink, activeRbTask,
        activeRbRoot, rbPhase, rbTmpDigest, bootAbortedNonTail,
        wrongRootMutated, regularRoot, regularReleased, capRollbackDone,
        tampered, crashes
       >>

(* 4C-3 RollbackExecutor::recover_unmutated_prepared_mutations on boot:
 * Acquires non-blocking exclusive Level-1 <db>-writer.lock (~AnyWriterActive),
 * verifies disk[f] = before outside tx, then under cas_io_lock re-verifies
 * seq = MAX(wal_seq), Prepared, active v5 voucher, no active rollback plan,
 * and flips Prepared -> Failed + consumes voucher in one short tx. *)
BootRecoverUnmutatedPrepared(t, seq) ==
    /\ casIoLock = "Free"
    /\ activeRbTask = NoTask
    /\ (Fault = "NoWriterGuard" \/ ~AnyWriterActive)
    /\ planState[t] \notin {"Planned", "InProgress"}
    /\ walLen[t] > 0
    /\ seq \in 1..MaxWal(t)
    /\ seq <= walLen[t]
    /\ (Fault = "NoTailRecheck" \/ seq = walLen[t])
    /\ LET f == walFile[t][seq]
       IN /\ walState[t][seq] = "Prepared"
          /\ walVoucher[t][seq] /= NoVoucher
          /\ disk[f] = walBefore[t][seq]
          /\ walState' = [walState EXCEPT ![t][seq] = "Failed"]
          /\ ConsumeWalVoucher(t, seq, "Abort")
          /\ bootAbortedNonTail' = (bootAbortedNonTail \/ seq < walLen[t])
    /\ UNCHANGED <<
        scenario, disk, casBlob, taskRoot, walLen, walFile, walBefore,
        walAfter, planState, planCurrent, planTarget, reportBoundSeq,
        reportDigest, reportStale, verifyVerdict, legacyRef, manualPin,
        writerActive, activeRbTask, activeRbRoot, rbPhase, rbTmpDigest,
        wrongRootMutated, regularRoot, regularReleased, capRollbackDone,
        tampered, crashes
       >>

(* bind_and_persist_report (report_binding.rs, exercised in MultiStepVerify) *)
BindVerifyReport ==
    /\ scenario = "MultiStepVerify"
    /\ planState["t1"] = "None"
    /\ reportBoundSeq = 0
    /\ walLen["t1"] > 0
    /\ LET seq == walLen["t1"]
       IN /\ walState["t1"][seq] = "Committed"
          /\ disk[walFile["t1"][seq]] = walAfter["t1"][seq]
          /\ reportBoundSeq' = seq
          /\ reportDigest' = walAfter["t1"][seq]
          /\ reportStale' = FALSE
          /\ verifyVerdict' = "Fresh"
    /\ UNCHANGED <<
        scenario, disk, casBlob, casPresent, casRef, casPinned, rootRowPresent,
        rootRef, rootPin, usedReg, usedRb, taskRoot, walLen, walFile,
        walBefore, walState, walAfter, walVoucher, planState, planCurrent,
        planTarget, legacyRef, manualPin, writerActive, casIoLock,
        pendingUnlink, activeRbTask, activeRbRoot, rbPhase, rbTmpDigest,
        bootAbortedNonTail, wrongRootMutated, regularRoot, regularReleased,
        capRollbackDone, tampered, crashes
       >>

(* External tamper of t1's latest committed workspace file outside Flowy. *)
ExternalTamper ==
    /\ scenario = "MultiStepVerify"
    /\ ~tampered
    /\ planState["t1"] \in {"None", "Planned", "InProgress"}
    /\ rbPhase = "Idle"
    /\ walLen["t1"] > 0
    /\ LET seq == walLen["t1"]
           f == walFile["t1"][seq]
       IN /\ walState["t1"][seq] = "Committed"
          /\ disk[f] = walAfter["t1"][seq]
          /\ disk' = [disk EXCEPT ![f] = "ext"]
          /\ tampered' = TRUE
          /\ verifyVerdict' =
               IF reportBoundSeq > 0 /\ walFile["t1"][reportBoundSeq] = f /\ verifyVerdict = "Fresh"
               THEN "None"
               ELSE verifyVerdict
    /\ UNCHANGED <<
        scenario, casBlob, casPresent, casRef, casPinned, rootRowPresent,
        rootRef, rootPin, usedReg, usedRb, taskRoot, walLen, walFile,
        walBefore, walState, walAfter, walVoucher, planState, planCurrent,
        planTarget, reportBoundSeq, reportDigest, reportStale, legacyRef,
        manualPin, writerActive, casIoLock, pendingUnlink, activeRbTask,
        activeRbRoot, rbPhase, rbTmpDigest, bootAbortedNonTail,
        wrongRootMutated, regularRoot, regularReleased, capRollbackDone,
        crashes
       >>

(* verify_report_freshness (report_binding.rs) *)
CheckVerifyFreshness ==
    /\ reportBoundSeq > 0
    /\ verifyVerdict /= "Stale"
    /\ LET f == walFile["t1"][reportBoundSeq]
           drifted == reportStale
                      \/ disk[f] /= reportDigest
                      \/ LatestNonFailedSeqFor(f) > reportBoundSeq
                      \/ walState["t1"][reportBoundSeq] = "RolledBack"
       IN IF drifted
          THEN /\ reportStale' = TRUE
               /\ verifyVerdict' = "Stale"
          ELSE /\ verifyVerdict' = "Fresh"
               /\ UNCHANGED reportStale
    /\ UNCHANGED <<
        scenario, disk, casBlob, casPresent, casRef, casPinned, rootRowPresent,
        rootRef, rootPin, usedReg, usedRb, taskRoot, walLen, walFile,
        walBefore, walState, walAfter, walVoucher, planState, planCurrent,
        planTarget, reportBoundSeq, reportDigest, legacyRef, manualPin,
        writerActive, casIoLock, pendingUnlink, activeRbTask, activeRbRoot,
        rbPhase, rbTmpDigest, bootAbortedNonTail, wrongRootMutated,
        regularRoot, regularReleased, capRollbackDone, tampered, crashes
       >>

(* --------------------------------------------------------------------------
 * 3. Five-step crash-resumable RollbackExecutor + Wrong-Root Isolation (4C-2)
 * -------------------------------------------------------------------------- *)

(* Step 1: plan_rollback(t, target) executed by owning root execRoot = taskRoot[t]
 * holding non-blocking exclusive Level-1 <db>-writer.lock (~AnyWriterActive). *)
RollbackStep1_Plan(t, target) ==
    /\ (Fault = "SharedUndoLock" \/ ~AnyWriterActive)
    /\ taskRoot[t] /= NoRoot
    /\ walLen[t] > 0
    /\ \/ (planState[t] = "None"
           /\ IF t = "t1" /\ walLen["t1"] = 2 THEN target \in {0, 1} ELSE target = 0)
       \/ (t = "t1" /\ planState["t1"] = "Completed" /\ planTarget["t1"] = 1 /\ target = 0)
    /\ planState' = [planState EXCEPT ![t] = "Planned"]
    /\ planCurrent' = [planCurrent EXCEPT ![t] = walLen[t]]
    /\ planTarget' = [planTarget EXCEPT ![t] = target]
    /\ UNCHANGED <<
        scenario, disk, casBlob, casPresent, casRef, casPinned, rootRowPresent,
        rootRef, rootPin, usedReg, usedRb, taskRoot, walLen, walFile,
        walBefore, walState, walAfter, walVoucher, reportBoundSeq, reportDigest,
        reportStale, verifyVerdict, legacyRef, manualPin, writerActive,
        casIoLock, pendingUnlink, activeRbTask, activeRbRoot, rbPhase,
        rbTmpDigest, bootAbortedNonTail, wrongRootMutated, regularRoot,
        regularReleased, capRollbackDone, tampered, crashes
       >>

(* Wrong-root executor attempting plan_rollback, execute_next_step, or resume:
 * In the clean 4C-2 protocol, ownership validation rejects/skips BEFORE changing
 * planState or touching target disk. Under Fault="WrongRoot", mirrors the
 * pre-4C-2 bug (assess_wrong_root_resume) where wrong root marks plan Failed. *)
WrongRootRollbackAttempt(t, execRoot) ==
    /\ taskRoot[t] /= NoRoot
    /\ execRoot \in Roots \ {taskRoot[t]}
    /\ walLen[t] > 0
    /\ activeRbTask = NoTask
    /\ (planState[t] \in {"Planned", "InProgress"}
        \/ (planState[t] = "None" /\ ~writerActive[t]))
    /\ IF Fault = "WrongRoot"
       THEN /\ planState' = [planState EXCEPT ![t] = "Failed"]
            /\ wrongRootMutated' = TRUE
            /\ UNCHANGED <<
                scenario, disk, casBlob, casPresent, casRef, casPinned,
                rootRowPresent, rootRef, rootPin, usedReg, usedRb, taskRoot,
                walLen, walFile, walBefore, walState, walAfter, walVoucher,
                planCurrent, planTarget, reportBoundSeq, reportDigest,
                reportStale, verifyVerdict, legacyRef, manualPin, writerActive,
                casIoLock, pendingUnlink, activeRbTask, activeRbRoot, rbPhase,
                rbTmpDigest, bootAbortedNonTail, regularRoot, regularReleased,
                capRollbackDone, tampered, crashes
               >>
       ELSE UNCHANGED vars

(* Step 2: prepare_step + apply_wal_step digest verification by owning root
 * holding non-blocking exclusive Level-1 <db>-writer.lock (~AnyWriterActive). *)
RollbackStep2_Verify(t) ==
    /\ (Fault = "SharedUndoLock" \/ ~AnyWriterActive)
    /\ activeRbTask = NoTask
    /\ rbPhase = "Idle"
    /\ taskRoot[t] /= NoRoot
    /\ planState[t] \in {"Planned", "InProgress"}
    /\ planCurrent[t] > planTarget[t]
    /\ LET seq == planCurrent[t]
           f == walFile[t][seq]
           before == walBefore[t][seq]
           st == walState[t][seq]
           exp == walAfter[t][seq]
           obs == disk[f]
           r == taskRoot[t]
       IN CASE st = "RolledBack" ->
                /\ planState' = [planState EXCEPT ![t] = "InProgress"]
                /\ activeRbTask' = t
                /\ activeRbRoot' = r
                /\ rbPhase' = "ReadyCommit"
            [] st = "Failed" ->
                /\ planState' = [planState EXCEPT ![t] = "InProgress"]
                /\ activeRbTask' = t
                /\ activeRbRoot' = r
                /\ rbPhase' = "ReadyCommit"
            [] st = "Committed" ->
                IF obs = before
                THEN (* Crash between Step 4 and Step 5: already restored on disk *)
                     /\ planState' = [planState EXCEPT ![t] = "InProgress"]
                     /\ activeRbTask' = t
                     /\ activeRbRoot' = r
                     /\ rbPhase' = "ReadyCommit"
                ELSE IF obs = exp
                THEN /\ planState' = [planState EXCEPT ![t] = "InProgress"]
                     /\ activeRbTask' = t
                     /\ activeRbRoot' = r
                     /\ rbPhase' = "Verified"
                ELSE (* TargetModifiedExternally -> fail closed *)
                     /\ planState' = [planState EXCEPT ![t] = "Failed"]
                     /\ UNCHANGED <<activeRbTask, activeRbRoot, rbPhase>>
            [] st = "Prepared" ->
                IF obs = before
                THEN /\ planState' = [planState EXCEPT ![t] = "InProgress"]
                     /\ activeRbTask' = t
                     /\ activeRbRoot' = r
                     /\ rbPhase' = "ReadyCommit"
                ELSE (* Uncommitted or partial crash write: restore pre-image *)
                     /\ planState' = [planState EXCEPT ![t] = "InProgress"]
                     /\ activeRbTask' = t
                     /\ activeRbRoot' = r
                     /\ rbPhase' = "Verified"
    /\ UNCHANGED <<
        scenario, disk, casBlob, casPresent, casRef, casPinned, rootRowPresent,
        rootRef, rootPin, usedReg, usedRb, taskRoot, walLen, walFile,
        walBefore, walState, walAfter, walVoucher, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict, legacyRef,
        manualPin, writerActive, casIoLock, pendingUnlink, rbTmpDigest,
        bootAbortedNonTail, wrongRootMutated, regularRoot, regularReleased,
        capRollbackDone, tampered, crashes
       >>

(* Step 3: restore_from_cas_atomic reads immutable blob from task's own CAS root *)
RollbackStep3_StageTmp ==
    /\ activeRbTask /= NoTask
    /\ rbPhase = "Verified"
    /\ LET t == activeRbTask
           r == activeRbRoot
           before == walBefore[t][planCurrent[t]]
       IN IF casBlob[<<r, before>>]
          THEN /\ rbTmpDigest' = before
               /\ rbPhase' = "Staged"
               /\ UNCHANGED <<planState, activeRbTask, activeRbRoot>>
          ELSE (* MissingCasObject -> fail closed *)
               /\ planState' = [planState EXCEPT ![t] = "Failed"]
               /\ activeRbTask' = NoTask
               /\ activeRbRoot' = NoRoot
               /\ rbPhase' = "Idle"
               /\ rbTmpDigest' = NoDigest
    /\ UNCHANGED <<
        scenario, disk, casBlob, casPresent, casRef, casPinned, rootRowPresent,
        rootRef, rootPin, usedReg, usedRb, taskRoot, walLen, walFile,
        walBefore, walState, walAfter, walVoucher, planCurrent, planTarget,
        reportBoundSeq, reportDigest, reportStale, verifyVerdict, legacyRef,
        manualPin, writerActive, casIoLock, pendingUnlink, bootAbortedNonTail,
        wrongRootMutated, regularRoot, regularReleased, capRollbackDone,
        tampered, crashes
       >>

(* Step 4: fsync + atomic rename .tmp -> target file *)
RollbackStep4_AtomicRename ==
    /\ activeRbTask /= NoTask
    /\ rbPhase = "Staged"
    /\ LET t == activeRbTask
           f == walFile[t][planCurrent[t]]
       IN /\ disk' = [disk EXCEPT ![f] = rbTmpDigest]
          /\ rbTmpDigest' = NoDigest
          /\ rbPhase' = "Renamed"
          /\ verifyVerdict' =
               IF t = "t1" /\ reportBoundSeq > 0
                  /\ walFile["t1"][reportBoundSeq] = f
                  /\ verifyVerdict = "Fresh"
               THEN "None"
               ELSE verifyVerdict
    /\ UNCHANGED <<
        scenario, casBlob, casPresent, casRef, casPinned, rootRowPresent,
        rootRef, rootPin, usedReg, usedRb, taskRoot, walLen, walFile,
        walBefore, walState, walAfter, walVoucher, planState, planCurrent,
        planTarget, reportBoundSeq, reportDigest, reportStale, legacyRef,
        manualPin, writerActive, casIoLock, pendingUnlink, activeRbTask,
        activeRbRoot, bootAbortedNonTail, wrongRootMutated, regularRoot,
        regularReleased, capRollbackDone, tampered, crashes
       >>

(* Step 5 (4C-2): under cas_io_lock, single tx marks WAL RolledBack + consumes exact
 * v5 voucher + advances plan; schedules local disk vacate/unlink after tx commit. *)
RollbackStep5_CommitWal ==
    /\ casIoLock = "Free"
    /\ activeRbTask /= NoTask
    /\ rbPhase \in {"Renamed", "ReadyCommit"}
    /\ LET t == activeRbTask
           seq == planCurrent[t]
           nextSeq == seq - 1
           done == nextSeq <= planTarget[t]
       IN /\ walState' = [walState EXCEPT ![t][seq] = "RolledBack"]
          /\ ConsumeWalVoucher(t, seq, "Step5")
          /\ planCurrent' = [planCurrent EXCEPT ![t] = nextSeq]
          /\ planState' = [planState EXCEPT ![t] = IF done THEN "Completed" ELSE "InProgress"]
          /\ activeRbTask' = NoTask
          /\ activeRbRoot' = NoRoot
          /\ rbPhase' = "Idle"
          /\ verifyVerdict' =
               IF t = "t1" /\ reportBoundSeq = seq /\ verifyVerdict = "Fresh"
               THEN "None"
               ELSE verifyVerdict
    /\ UNCHANGED <<
        scenario, disk, casBlob, taskRoot, walLen, walFile, walBefore,
        walAfter, planTarget, reportBoundSeq, reportDigest, reportStale,
        legacyRef, manualPin, writerActive, rbTmpDigest, bootAbortedNonTail,
        wrongRootMutated, regularRoot, regularReleased, capRollbackDone,
        tampered, crashes
       >>

(* --------------------------------------------------------------------------
 * 4. Process crash & cold reboot (full process crash OR independent writer
 *    process exit/crash releasing its OS shared <db>-writer.lock)
 * -------------------------------------------------------------------------- *)

ProcessCrashAndReboot ==
    /\ crashes < MaxCrashes
    /\ (casIoLock /= "Free"
        \/ activeRbTask /= NoTask
        \/ \E t \in Tasks : writerActive[t] \/ planState[t] \in {"Planned", "InProgress"})
    /\ crashes' = crashes + 1
    /\ writerActive' = [t \in Tasks |-> FALSE]
    /\ casIoLock' = "Free"
    /\ pendingUnlink' = {}
    /\ activeRbTask' = NoTask
    /\ activeRbRoot' = NoRoot
    /\ rbPhase' = "Idle"
    /\ rbTmpDigest' = NoDigest
    /\ UNCHANGED <<
        scenario, disk, casBlob, casPresent, casRef, casPinned, rootRowPresent,
        rootRef, rootPin, usedReg, usedRb, taskRoot, walLen, walFile,
        walBefore, walState, walAfter, walVoucher, planState, planCurrent,
        planTarget, reportBoundSeq, reportDigest, reportStale, verifyVerdict,
        legacyRef, manualPin, bootAbortedNonTail, wrongRootMutated,
        regularRoot, regularReleased, capRollbackDone, tampered
       >>

(* Independent writer process dies while peer process stays alive (dual-process) *)
WriterProcessCrash(t) ==
    /\ crashes < MaxCrashes
    /\ writerActive[t]
    /\ \E u \in Tasks \ {t} : writerActive[u]
    /\ crashes' = crashes + 1
    /\ writerActive' = [writerActive EXCEPT ![t] = FALSE]
    /\ UNCHANGED <<
        scenario, disk, casBlob, casPresent, casRef, casPinned, rootRowPresent,
        rootRef, rootPin, usedReg, usedRb, taskRoot, walLen, walFile,
        walBefore, walState, walAfter, walVoucher, planState, planCurrent,
        planTarget, reportBoundSeq, reportDigest, reportStale, verifyVerdict,
        legacyRef, manualPin, casIoLock, pendingUnlink, activeRbTask,
        activeRbRoot, rbPhase, rbTmpDigest, bootAbortedNonTail,
        wrongRootMutated, regularRoot, regularReleased, capRollbackDone,
        tampered
       >>

(* Terminal no-op so TLC NoDeadlock holds strictly in settled states only. *)
TaskSettled(t) ==
    /\ ~writerActive[t]
    /\ \/ planState[t] = "Failed"
       \/ (/\ planState[t] \notin {"Planned", "InProgress"}
           /\ \A k \in 1..MaxWal(t) : k <= walLen[t] => walState[t][k] /= "Prepared")

Done ==
    /\ casIoLock = "Free"
    /\ pendingUnlink = {}
    /\ activeRbTask = NoTask
    /\ rbPhase = "Idle"
    /\ \A t \in Tasks : TaskSettled(t)
    /\ UNCHANGED vars

Next ==
    \/ \E r \in Roots : StoreRegular(r)
    \/ ReleaseRegularRef
    \/ ReconcileLegacyRoot
    \/ \E r \in Roots, d \in Digests : PublicReleaseRollbackPin(r, d)
    \/ \E gcRoots \in { {"r1"}, {"r2"}, Roots } : GcAcrossRoots(gcRoots)
    \/ FinishPendingUnlink
    \/ \E t \in Tasks, r \in Roots, f \in Files : PrepareBackupAndWalAtomically(t, r, f)
    \/ PrepareBackupWalCapRollback
    \/ \E t \in Tasks : WriteTargetDisk(t)
    \/ \E t \in Tasks : CommitMutationWal(t)
    \/ \E t \in Tasks : AbortPreparedWal(t)
    \/ \E t \in Tasks : AbortPreparedRejectedOnDrift(t)
    \/ \E t \in Tasks, seq \in {1, 2} : BootRecoverUnmutatedPrepared(t, seq)
    \/ BindVerifyReport
    \/ ExternalTamper
    \/ CheckVerifyFreshness
    \/ \E t \in Tasks, target \in {0, 1} : RollbackStep1_Plan(t, target)
    \/ \E t \in Tasks, execRoot \in Roots : WrongRootRollbackAttempt(t, execRoot)
    \/ \E t \in Tasks : RollbackStep2_Verify(t)
    \/ RollbackStep3_StageTmp
    \/ RollbackStep4_AtomicRename
    \/ RollbackStep5_CommitWal
    \/ ProcessCrashAndReboot
    \/ \E t \in Tasks : WriterProcessCrash(t)
    \/ Done

Spec == Init /\ [][Next]_vars

(* ==========================================================================
 * INVARIANTS (5 original + 2 new PR-4C-3 §5 invariants; must never be weakened)
 * ========================================================================== *)

(* 1. Every per-root live ref is backed by its own root's immutable CAS blob on disk,
 *    and every live global/legacy ref has a healthy backing blob on disk. *)
RefCountBackedByBlob ==
    /\ \A r \in Roots, d \in Digests :
        rootRef[<<r, d>>] > 0 => casBlob[<<r, d>>]
    /\ \A d \in Digests :
        (casPresent[d] /\ casRef[d] > 0) => (\E r \in Roots : casBlob[<<r, d>>])
    /\ \A d \in Digests :
        legacyRef[d] > 0 => casBlob[<<LegacyOwner(d), d>>]

(* 2. Quota ledger equals the exact byte sum of live regular & rollback CAS rows,
 *    and regular writes never encroach on RollbackReserve. *)
QuotaLedgerExact ==
    /\ usedReg = SumBytes(RegularRows)
    /\ usedRb = SumBytes(RollbackRows)
    /\ usedReg <= RegularLimit
    /\ usedRb <= RollbackReserve

(* 3. Per-root rollback pins never drop below active v5 vouchers, never exceed
 *    per-root refs, and global cas_objects.ref_count matches per-root sums plus
 *    any unattributed pre-v4 legacy ref (exact equality when legacyRef = 0). *)
VoucherFloorAndSumExact ==
    /\ \A r \in Roots, d \in Digests :
        /\ rootPin[<<r, d>>] >= CountVouchers(r, d)
        /\ rootPin[<<r, d>>] <= rootRef[<<r, d>>]
        /\ (~rootRowPresent[<<r, d>>] => (rootRef[<<r, d>>] = 0 /\ rootPin[<<r, d>>] = 0))
        /\ (rootPin[<<r, d>>] > 0 => casPinned[d])
    /\ \A d \in Digests :
        /\ (~casPresent[d] =>
                (casRef[d] = 0 /\ ~casPinned[d] /\ \A r \in Roots : ~rootRowPresent[<<r, d>>]))
        /\ casRef[d] >= SumRootRefs(d)
        /\ (legacyRef[d] = 0 => casRef[d] = SumRootRefs(d))
        /\ casRef[d] = SumRootRefs(d) + legacyRef[d]

(* 4. Crash-resumed rollback restores pre-images cleanly without overwriting
 *    externally tampered files, verify freshness never reports Fresh on drift/
 *    rollback/newer same-file writes, consumed vouchers never double-decrement,
 *    and boot recovery never auto-aborts a non-tail Prepared WAL entry. *)
CrashResumeIdempotent ==
    /\ ~bootAbortedNonTail
    /\ \A t \in Tasks :
        planState[t] = "Completed" =>
            /\ \A k \in 1..MaxWal(t) :
                (planTarget[t] < k /\ k <= walLen[t]) => walState[t][k] = "RolledBack"
            /\ IF planTarget[t] = 0
               THEN \A k \in 1..MaxWal(t) :
                        k <= walLen[t] => disk[walFile[t][k]] = OrigDigest(walFile[t][k])
               ELSE disk[walFile["t1"][2]] = walBefore["t1"][2]
    /\ (\E k \in 1..2 :
            k <= walLen["t1"] /\ planTarget["t1"] < k /\ disk[walFile["t1"][k]] = "ext")
       => planState["t1"] /= "Completed"
    /\ (verifyVerdict = "Fresh" =>
            /\ reportBoundSeq > 0
            /\ reportBoundSeq <= walLen["t1"]
            /\ ~reportStale
            /\ walState["t1"][reportBoundSeq] /= "RolledBack"
            /\ disk[walFile["t1"][reportBoundSeq]] = reportDigest
            /\ LatestNonFailedSeqFor(walFile["t1"][reportBoundSeq]) <= reportBoundSeq)
    /\ \A r \in Roots, d \in Digests :
        /\ rootPin[<<r, d>>] = CountVouchers(r, d) + manualPin[<<r, d>>]
        /\ rootRef[<<r, d>>] = rootPin[<<r, d>>] + RegularRefAt(r, d)

(* 5. Voucher-WAL exact lifecycle coupling and terminal rollback quota settlement. *)
AllTasksTerminated ==
    \A t \in Tasks :
        /\ ~writerActive[t]
        /\ planState[t] \notin {"Planned", "InProgress"}
        /\ \A k \in 1..MaxWal(t) : walState[t][k] \in {"None", "Failed", "RolledBack"}

NoNonWalRefs ==
    /\ (regularRoot = NoRoot \/ regularReleased)
    /\ \A d \in Digests : legacyRef[d] = 0
    /\ \A rd \in RootDigests : manualPin[rd] = 0

NoPendingGcOrUnlink ==
    /\ casIoLock = "Free"
    /\ pendingUnlink = {}
    /\ UnrefRootPairs = {}
    /\ UnrefGlobalDigests(rootRowPresent) = {}

TerminalQuotaSettled ==
    /\ \A tk \in AllWalSlots :
        LET t == tk[1]
            k == tk[2]
        IN /\ (walState[t][k] \in {"None", "Failed", "RolledBack"}
               => walVoucher[t][k] = NoVoucher)
           /\ (walState[t][k] \in {"Prepared", "Committed"}
               => walVoucher[t][k] = <<taskRoot[t], walBefore[t][k]>>)
    /\ (AllTasksTerminated /\ NoNonWalRefs /\ NoPendingGcOrUnlink) =>
        /\ \A tk \in AllWalSlots : walVoucher[tk[1]][tk[2]] = NoVoucher
        /\ usedRb = 0
        /\ usedReg = 0
        /\ \A d \in Digests : ~casPresent[d]

(* 6. PR-4C-3 §5 NEW: A live writer holding shared <db>-writer.lock can never have
 *    its in-flight tail Prepared WAL entry auto-aborted or its voucher stripped. *)
LiveWriterNotAutoAborted ==
    \A t \in Tasks :
        writerActive[t] =>
            /\ walLen[t] > 0
            /\ walState[t][walLen[t]] = "Prepared"
            /\ walVoucher[t][walLen[t]] = <<taskRoot[t], walBefore[t][walLen[t]]>>

(* 7. PR-4C-3 §5 NEW: An executor opened on a non-owning root never mutates a
 *    task's rollback plan or target file; active rollback always runs on owning root,
 *    and a plan only fails closed due to real external tamper or missing own-root blob. *)
WrongRootNeverMutatesPlanOrTarget ==
    /\ ~wrongRootMutated
    /\ (activeRbTask /= NoTask => activeRbRoot = taskRoot[activeRbTask])
    /\ \A t \in Tasks :
        planState[t] = "Failed" =>
            (\E k \in 1..MaxWal(t) :
                k <= walLen[t] /\ disk[walFile[t][k]] = "ext")
            \/ (\E k \in 1..MaxWal(t) :
                k <= walLen[t] /\ ~casBlob[<<taskRoot[t], walBefore[t][k]>>])

=============================================================================
