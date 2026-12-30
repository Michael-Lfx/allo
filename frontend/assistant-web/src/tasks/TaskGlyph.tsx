import { cn } from "@flowy/design-system";
import type { Task } from "../assistant-api/task";

export function TaskGlyph({state, className}: {state: Task["state"]; className?:string}) {
  if (state === "running") return (
    <span className={cn("rome-status-spin flex size-4 shrink-0",className)} aria-hidden>
      <svg viewBox="0 0 16 16" fill="none" className="size-full text-running/80">
        <circle cx="8" cy="8" r="5.5" stroke="currentColor" strokeOpacity="0.2" strokeWidth="1.75"/>
        <path d="M8 2.5A5.5 5.5 0 1 1 2.5 8" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round"/>
      </svg>
    </span>
  );
  return <svg aria-hidden viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2"
    strokeLinecap="round" strokeLinejoin="round" className={cn("size-4 shrink-0",
      state==="waiting" ? "text-warning/80" : state==="finished" ? "text-success/80" :
      state==="failed" ? "text-destructive/80" : "text-subtle-foreground", className)}>
    <circle cx="12" cy="12" r="10"/>
    {state==="waiting" && <path d="M12 8v4m0 4h.01"/>}
    {state==="finished" && <path d="m8 12 3 3 5-6"/>}
    {state==="failed" && <path d="m9 9 6 6m0-6-6 6"/>}
    {state==="stopped" && <rect x="9" y="9" width="6" height="6"/>}
    {state==="paused" && <path d="M10 9v6m4-6v6"/>}
    {state==="queued" && <path d="M12 6v6l4 2"/>}
  </svg>;
}
