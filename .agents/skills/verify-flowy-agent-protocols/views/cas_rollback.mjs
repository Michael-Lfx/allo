export const title = "Multi-Root CAS Backup, Writer Exclusion, v5 Pin Vouchers, Quota Ledger, and 5-Step Rollback";

export const colors = {
  Mutating: "blue",
  Rollback: "orange",
  Settled: "teal",
  Failed: "pink",
};

const anyPlanState = (v, target) =>
  v.planState && (v.planState.t1 === target || v.planState.t2 === target);

const anyWalState = (v, target) => {
  if (!v.walState) return false;
  for (const t of ["t1", "t2"]) {
    const seqs = v.walState[t];
    if (!seqs) continue;
    for (const k of Object.keys(seqs)) {
      if (seqs[k] === target) return true;
    }
  }
  return false;
};

export const state = (v) => {
  if (v.casIoLock && v.casIoLock !== "Free") {
    if (v.casIoLock === "Gc") return "GC unlinking blobs";
    if (v.casIoLock === "ReleasePin") return "Releasing rollback pin blob";
    if (v.casIoLock === "Abort") return "Abort unlinking vacated blob";
    if (v.casIoLock === "Step5") return "Step 5 unlinking vacated blob";
    if (v.casIoLock === "CapRollback") return "Cleaning up rolled-back blob";
    return "Pending disk unlink";
  }
  if (anyPlanState(v, "Failed")) return "Rollback failed closed";
  if (anyPlanState(v, "InProgress")) {
    if (v.rbPhase === "Verified") return "Step 2 verified";
    if (v.rbPhase === "Staged") return "Step 3 CAS staged";
    if (v.rbPhase === "Renamed") return "Step 4 restored on disk";
    if (v.rbPhase === "ReadyCommit") return "Already restored on disk";
    return "Rollback in progress";
  }
  if (anyPlanState(v, "Planned")) return "Rollback planned";
  if (v.tampered) return "Target tampered externally";
  if (anyWalState(v, "Prepared")) {
    if (v.writerActive && (v.writerActive.t1 || v.writerActive.t2)) {
      return "Live writer with prepared WAL";
    }
    return "Orphan prepared WAL after writer exit";
  }
  if (anyWalState(v, "Committed")) {
    return v.verifyVerdict === "Fresh" ? "Committed and verified" : "Mutation committed";
  }
  if (anyPlanState(v, "Completed")) {
    return v.usedRb === 0 ? "Rollback completed and settled" : "Rollback completed (quota retained)";
  }
  if (anyWalState(v, "Failed")) {
    return v.usedRb === 0 ? "Aborted and settled" : "Aborted (shared or legacy pin)";
  }
  if (v.usedRb > 0 || v.usedReg > 0) return "Idle with retained CAS refs";
  return "Clean workspaces";
};

export const group = (v) => {
  if (anyPlanState(v, "Failed")) return "Failed";
  if (anyPlanState(v, "Planned") || anyPlanState(v, "InProgress")) return "Rollback";
  if (
    v.casIoLock === "Free" &&
    !anyWalState(v, "Prepared") &&
    !anyWalState(v, "Committed") &&
    (anyPlanState(v, "Completed") || anyWalState(v, "Failed"))
  ) {
    return "Settled";
  }
  return "Mutating";
};

export const step = (action, from, to) => {
  switch (action) {
    case "StoreRegular":
      return "store regular CAS blob";
    case "ReleaseRegularRef":
      return "release regular CAS ref";
    case "ReconcileLegacyRoot":
      return "reconcile legacy root attribution";
    case "PublicReleaseRollbackPin":
      return "public release rollback pin";
    case "GcAcrossRoots":
      return "GC deletes unreferenced DB rows";
    case "FinishPendingUnlink":
      return "vacate and unlink local blob";
    case "PrepareBackupAndWalAtomically":
      return "acquire writer lock and prepare WAL + voucher";
    case "PrepareBackupWalCapRollback":
      return to.casIoLock === "CapRollback"
        ? "WAL cap fails and rolls back unowned blob"
        : "WAL cap fails keeping owned blob";
    case "WriteTargetDisk":
      return "write mutated bytes to disk";
    case "CommitMutationWal":
      return "commit WAL and release writer lock";
    case "AbortPreparedWal":
      return "abort unmutated WAL and consume voucher";
    case "AbortPreparedRejectedOnDrift":
      return "reject abort after disk drift (preserve Prepared)";
    case "BootRecoverUnmutatedPrepared":
      return "boot recovery aborts unmutated tail Prepared WAL";
    case "BindVerifyReport":
      return "bind fresh verify report";
    case "ExternalTamper":
      return "external edit tampers file";
    case "CheckVerifyFreshness":
      return to.verifyVerdict === "Stale"
        ? "freshness check marks report stale"
        : "freshness check confirms fresh";
    case "RollbackStep1_Plan":
      return "plan rollback on owning root";
    case "WrongRootRollbackAttempt":
      return to.wrongRootMutated
        ? "wrong-root executor mutates plan"
        : "wrong-root executor skips/rejects without mutation";
    case "RollbackStep2_Verify":
      if (anyPlanState(to, "Failed")) return "digest mismatch fails closed";
      if (to.rbPhase === "ReadyCommit") return "disk already matches pre-image";
      return "verify target digest";
    case "RollbackStep3_StageTmp":
      return anyPlanState(to, "Failed")
        ? "missing CAS blob fails closed"
        : "stage CAS blob to temp file";
    case "RollbackStep4_AtomicRename":
      return "atomic rename restores file";
    case "RollbackStep5_CommitWal":
      return "mark WAL rolled back and consume voucher";
    case "ProcessCrashAndReboot":
      return "process crashes and reboots";
    case "WriterProcessCrash":
      return "single writer exits/crashes releasing shared lock";
    case "Done":
      return "stay settled";
    default:
      return action;
  }
};
