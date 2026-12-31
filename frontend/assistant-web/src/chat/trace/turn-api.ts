export function turnTraceKey(
  sessionId: string,
  turnId: string,
  suffix: "trace.json" | "feedback" | "forks",
): string {
  return `${encodeURIComponent(sessionId)}/${encodeURIComponent(
    turnId,
  )}/${suffix}`;
}
