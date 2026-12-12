export const title = "Work Pool, Deferred Terminal Settlement, and Cancellation";

export const colors = {
  Idle: "blue",
  Active: "orange",
  Deferred: "purple",
  Settled: "teal",
};

const sessionLabel = (v, s) => {
  const live = v.liveStatus[s];
  const eng = v.engineTurn[s];
  const idx = v.indexStatus[s];
  const def = v.deferredTerminal[s];
  if (v.engineActive[s]) {
    return v.engineCancelling[s] ? "Reaping cancel" : "Running turn";
  }
  if (v.indexSyncPending[s]) {
    return `${live} (index ${idx} unsynced)`;
  }
  if (def === "Error") return "Deferred error window";
  if (def === "Completed") return "Deferred completed window";
  if (def === "Stopped") return "Deferred stop window";
  if (live !== eng) return `${live} (durable ${eng})`;
  return live;
};

export const state = (v) => ({
  Router: sessionLabel(v, "router"),
  Worker: sessionLabel(v, "worker"),
});

export const group = (v) => {
  if (v.engineActive.router || v.engineActive.worker) return "Active";
  if (v.deferredTerminal.router !== "None" || v.deferredTerminal.worker !== "None") {
    return "Deferred";
  }
  if (v.turnPhase.router === "Idle" && v.turnPhase.worker === "Idle") return "Settled";
  return "Idle";
};

export const step = (action, from, to) => {
  switch (action) {
    case "ClaimAndStartTurn":
      return "claim slot and start turn";
    case "BounceUnboundReceipt":
      return "busy-bounce unbound sibling receipt";
    case "EngineFinishCompleted":
      return "engine finishes turn completed";
    case "EngineFinishError":
      return "engine fails turn and stages deferred error";
    case "EngineSettleCancelled":
      return "engine settles active cancel as Stopped";
    case "AwaitFastCancelSettle":
      return "fast cancel waiter flips live Stopping to Stopped";
    case "PostTurnFinishAccepted":
      return "settle owned receipt claim";
    case "PostTurnReleaseSlot":
      return "release WorkPool slot after SQLite settles";
    case "FlushDeferredGuard":
      return "DeferredTerminalGuard flushes live status";
    case "CancelSession":
      return "user cancels session";
    case "PersistCancelIndex":
      return "persist cancelled status to index.json";
    case "CancelReceipt":
      return "user cancels receipt";
    case "ColdCrashAndRestart":
      return "cold crash and restart hydration";
    case "Done":
      return "stay settled";
    default:
      return action;
  }
};
