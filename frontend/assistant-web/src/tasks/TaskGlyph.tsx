import { Circle, CircleAlert, CircleCheck, CirclePause, CircleStop, CircleX, Clock, cn } from "@flowy/design-system";
import type { Task } from "../assistant-api/task";

/**
 * The running mark: an open ring that spins, in the running blue softened as
 * the other status hues are. It is the one glyph that moves, so work under
 * way reads at a glance.
 */
function RunningSpinner({ className }: { className?: string }) {
  return (
    <span className={cn("rome-status-spin flex shrink-0", className)} aria-hidden>
      <svg viewBox="0 0 16 16" fill="none" className="size-full text-running/80">
        <circle
          cx="8"
          cy="8"
          r="5.5"
          stroke="currentColor"
          strokeOpacity="0.2"
          strokeWidth="1.75"
        />
        <path
          d="M8 2.5A5.5 5.5 0 1 1 2.5 8"
          stroke="currentColor"
          strokeWidth="1.75"
          strokeLinecap="round"
        />
      </svg>
    </span>
  );
}

const marks = new Map([
  ["waiting", CircleAlert],
  ["queued", Clock],
  ["paused", CirclePause],
  ["finished", CircleCheck],
  ["stopped", CircleStop],
  ["failed", CircleX],
]);

export function TaskGlyph({ state, className }: { state: Task["state"]; className?: string }) {
  if (state === "running") return <RunningSpinner className={cn("size-4", className)} />;
  const Glyph = marks.get(state) ?? Circle;
  return (
    <Glyph
      className={cn(
        "size-4 shrink-0",
        state === "waiting"
          ? "text-warning/80"
          : state === "finished"
            ? "text-success/80"
            : state === "failed"
              ? "text-destructive/80"
              : "text-subtle-foreground",
        className,
      )}
      aria-hidden
    />
  );
}
