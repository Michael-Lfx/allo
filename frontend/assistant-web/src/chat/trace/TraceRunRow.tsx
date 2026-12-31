import { Layers3 } from "@flowy/design-system";
import type { TraceEventDto, TraceRunSegment } from "./AgentTrace";
import { formatDuration } from "./CollapsedTraceSummary";
import { CollapsibleTraceRow } from "./CollapsibleTraceRow";

export function TraceRunRow({
  run,
  renderRunBlocks,
  live = false,
}: {
  run: TraceRunSegment;
  renderRunBlocks: (blocks: TraceEventDto[], live: boolean) => React.ReactNode;
  live?: boolean;
}) {
  const durationStr = formatDuration(run.durationMs);
  return (
    <CollapsibleTraceRow
      defaultOpen
      icon={<Layers3 aria-hidden className="h-3.5 w-3.5" />}
      label={run.app.name}
      labelSuffix={
        run.count > 1 ? (
          <span className="flex-none font-mono text-aux text-subtle-foreground">×{run.count}</span>
        ) : null
      }
      meta={
        durationStr ? (
          <span className="flex-none font-mono text-aux font-normal tracking-wide text-subtle-foreground">
            {durationStr}
          </span>
        ) : null
      }
    >
      {renderRunBlocks(run.blocks, live)}
    </CollapsibleTraceRow>
  );
}
