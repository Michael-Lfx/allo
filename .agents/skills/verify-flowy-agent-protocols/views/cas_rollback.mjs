export const title = "CAS Backup, Quota Ledger, and 5-Step Crash-Resumable Rollback";

export const colors = {
  Mutating: "blue",
  Rollback: "orange",
  Settled: "teal",
  Failed: "pink",
};

export const state = (v) => {
  if (v.planState === "Completed") return "Rollback completed";
  if (v.planState === "Failed") return "Rollback failed closed";
  if (v.planState === "Planned") return "Rollback planned";
  if (v.planState === "InProgress") {
    if (v.rbPhase === "Verified") return "Step 2 verified";
    if (v.rbPhase === "Staged") return "Step 3 CAS staged";
    if (v.rbPhase === "Renamed") return "Step 4 restored on disk";
    if (v.rbPhase === "ReadyCommit") return "Already restored on disk";
    return "Rollback in progress";
  }
  if (v.tampered) return "Target tampered externally";
  if (v.walLen === 0) {
    if (v.prepBackedUp > 0) {
      return v.casBlob.d1 ? "Backup pinned in CAS" : "Backup pinned (CAS blob missing)";
    }
    if (v.gcPendingUnlink && v.gcPendingUnlink.length > 0) return "GC pending disk unlink";
    if (v.casPresent.d1) {
      return v.casRef.d1 === 0 ? "Regular CAS unreferenced" : "Regular CAS stored";
    }
    return "Clean workspace";
  }
  const latest = v.walState[v.walLen];
  if (latest === "Prepared") return "WAL prepared";
  if (latest === "Committed") {
    return v.verifyVerdict === "Fresh" ? "Committed and verified" : "Mutation committed";
  }
  return "Mutation aborted";
};

export const group = (v) => {
  if (v.planState === "Completed") return "Settled";
  if (v.planState === "Failed") return "Failed";
  if (v.planState === "Planned" || v.planState === "InProgress") return "Rollback";
  return "Mutating";
};

export const step = (action, from, to) => {
  switch (action) {
    case "StoreRegularD1":
      return "regular CAS write";
    case "ReleaseRegularRefD1":
      return "release regular ref";
    case "GcBeginDelete":
      return "GC deletes unreferenced DB rows";
    case "GcFinishUnlink":
      return "GC unlinks deleted blobs";
    case "ReleaseRollbackPinBegin":
      return "release rollback pin";
    case "ReleaseRollbackPinUnlink":
      return "unlink released rollback blob";
    case "PrepareMutationBackup":
      return "backup original file to CAS";
    case "PrepareMutationWal":
      return "append Prepared WAL entry";
    case "WriteTargetDisk":
      return "write new bytes to disk";
    case "CommitMutationWal":
      return "commit WAL entry";
    case "AbortPreparedWal":
      return "abort uncommitted WAL entry";
    case "BindVerifyReport":
      return "bind fresh verify report";
    case "ExternalTamper":
      return "external edit tampers file";
    case "CheckVerifyFreshness":
      return to.verifyVerdict === "Stale"
        ? "freshness check marks report stale"
        : "freshness check confirms fresh";
    case "RollbackStep1_Plan":
      return "plan rollback";
    case "RollbackStep2_Verify":
      if (to.planState === "Failed") return "digest mismatch fails closed";
      if (to.rbPhase === "ReadyCommit") return "disk already matches pre-image";
      return "verify target digest";
    case "RollbackStep3_StageTmp":
      return to.planState === "Failed"
        ? "missing CAS blob fails closed"
        : "stage CAS blob to temp file";
    case "RollbackStep4_AtomicRename":
      return "atomic rename restores file";
    case "RollbackStep5_CommitWal":
      return to.planState === "Completed"
        ? "mark WAL rolled back and complete"
        : "mark WAL rolled back and step next";
    case "ProcessCrashAndReboot":
      return "process crashes and reboots";
    case "Done":
      return "stay settled";
    default:
      return action;
  }
};
