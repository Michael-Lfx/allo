import { memo } from "react";
import { useTranslation } from "react-i18next";
import type { TraceSnapshot } from "./trace/AgentTrace";
import { ChatBubble } from "./ChatBubble";
import { getThinkingBlockPreview } from "./entries/ThinkingBlock";

export const LiveTurnActivity = memo(function LiveTurnActivity({
  snapshot,
  textThroughOrdinal = -1,
  hasText,
}: {
  snapshot: TraceSnapshot | null;
  textThroughOrdinal?: number;
  hasText: boolean;
}) {
  const { t } = useTranslation("activity");
  if (snapshot?.run && snapshot.run.status !== "running") return null;
  if (snapshot?.summary?.terminalError) return null;

  const latest = snapshot?.segments.at(-1);
  let label: string | undefined;
  if (latest && snapshot!.segments.length - 1 > textThroughOrdinal) {
    if (latest.kind === "event" && latest.block.kind === "thinking" && latest.block.status === "running") {
      label = getThinkingBlockPreview(
        latest.block.title.trim(),
        t("trace.summary.activity.thinking"),
      );
    } else if (latest.kind === "run") {
      label = t("trace.summary.activity.thinking");
      for (const segment of [...snapshot!.segments].reverse()) {
        if (segment.kind !== "run") break;
        const pending = segment.blocks.some(block => block.kind !== "usage" && block.status === "running");
        if (pending) {
          label = t("trace.summary.activity.usingApp", { app: segment.app.name });
          break;
        }
      }
    }
  }

  if (!label && hasText) return null;
  const thinking = t("trace.summary.activity.thinking");
  const status = label ?? thinking;
  // The rising dots alone say the agent is still running, so plain thinking
  // shows nothing else; spelling it out would repeat the dots. A specific
  // step, such as a thinking preview or the app in use, follows the dots on
  // one line, and a long preview is cut to that line.
  const step = status === thinking ? null : status;
  const typing = (
    <ChatBubble
      tone="received"
      className="flex h-10 items-center gap-2 py-0 md:max-w-md"
      role="status"
      aria-label={thinking}
    >
      <span className="flex shrink-0 items-center gap-1" aria-hidden>
        <span className="rome-typing-dot size-1.5 rounded-full bg-muted-foreground" />
        <span className="rome-typing-dot size-1.5 rounded-full bg-muted-foreground" />
        <span className="rome-typing-dot size-1.5 rounded-full bg-muted-foreground" />
      </span>
      {step ? (
        <span
          key={step}
          className="rome-status-fade min-w-0 truncate text-aux text-muted-foreground"
        >
          {step}
        </span>
      ) : (
        <span className="sr-only">{thinking}</span>
      )}
    </ChatBubble>
  );
  return typing;
});
