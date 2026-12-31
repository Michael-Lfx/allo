import { cn } from "@flowy/design-system";
import type { BuiltinNavEntry } from "./builtin-nav";

// Only the built-in tile is available in PA. Use Rome's compact search sizing.
export function TileIcon({ BuiltinIcon }: { BuiltinIcon: BuiltinNavEntry["Icon"] }) {
  return (
    <span
      className={cn(
        "inline-flex size-9 shrink-0 items-center justify-center rounded-8 border border-border",
        "bg-surface-muted text-muted-foreground",
        "group-data-[selected=true]:bg-background group-data-[selected=true]:text-foreground",
      )}
    >
      <BuiltinIcon className="size-4" aria-hidden />
    </span>
  );
}
