import { createContext } from "react";
import type { TraceSummary } from "./trace/AgentTrace";
import { CollapsedTraceButton } from "./trace/AgentTrace";
import type { TraceDrawerTarget } from "./trace/TraceDrawer";

export const OpenTrace = createContext<((target: TraceDrawerTarget) => void) | null>(null);

export function TraceTrigger({
  messageId,
  sessionId,
  turnId,
  summary,
  onOpen,
  errorExplained = false,
}: {
  messageId: string;
  sessionId: string;
  turnId: string | null;
  summary?: TraceSummary;
  onOpen: (target: TraceDrawerTarget) => void;
  /** A card beside the turn says why it failed, so the line leaves out the raw error. */
  errorExplained?: boolean;
}) {
  return (
    <CollapsedTraceButton
      summary={summary}
      errorExplained={errorExplained}
      onClick={() => onOpen(turnId
        ? {kind: "turn", sessionId, turnId, summary}
        : {kind: "stored", messageId, sessionId, turnId, summary})}
    />
  );
}
