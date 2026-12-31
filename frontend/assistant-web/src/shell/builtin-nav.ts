import { BrainCircuit, BookOpen, Clock, ListChecks, ChartColumn, MessageSquare, Sun } from "@flowy/design-system";
import type { ComponentType } from "react";

export interface BuiltinNavEntry {
  id: string;
  href: string;
  labelKey: string;
  Icon: ComponentType<{ className?: string; "aria-hidden"?: boolean }>;
  sidebarIconMotion?: "tilt";
}

// Only visual metadata is shared. AppGrid owns availability and destinations.
export const APP_NAV = {
  chat: { id: "chat", labelKey: "chat", Icon: MessageSquare, sidebarIconMotion: "tilt" },
  tasks: { id: "tasks", labelKey: "tasks", Icon: ListChecks },
  routines: { id: "routines", labelKey: "routines:title", Icon: Clock },
  memory: { id: "memory", labelKey: "files:memory.title", Icon: BrainCircuit },
  library: { id: "library", labelKey: "library", Icon: BookOpen },
  brief: { id: "brief", labelKey: "brief", Icon: Sun },
  usage: { id: "usage", labelKey: "usage", Icon: ChartColumn },
} satisfies Record<string, Omit<BuiltinNavEntry, "href">>;
