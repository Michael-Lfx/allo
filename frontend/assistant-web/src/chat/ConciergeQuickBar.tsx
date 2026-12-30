import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  Cpu, Folder, ListChecks, Popover, PopoverContent, PopoverTrigger,
} from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";
import { TaskList } from "../tasks/TaskList";

const chip = "touch-target inline-flex h-7 cursor-pointer items-center justify-center gap-1 rounded-8 px-2 text-aux text-muted-foreground outline-none outline-1 outline-transparent transition-colors select-none hover:bg-surface-hover hover:text-foreground focus-visible:outline-solid focus-visible:outline-ring/50 data-[state=open]:bg-surface-hover data-[state=open]:text-foreground [&_svg]:size-3.5 [&_svg]:shrink-0";

// The desktop contract exposes text availability, not a switchable model.
export function ConciergeQuickBar({ app }: { app: SessionController }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const text = app.features(null)?.text.state;
  const status = t(text === "available" ? "available" : text === "denied" ? "pa.feature.denied" : "pa.feature.checking");
  const capability = t("text") + " · " + status;
  return (
    <div
      role="toolbar"
      aria-label={t("compose")}
      data-concierge-quick-bar
      className="@container pointer-events-auto mt-1 max-md:[@media(hover:none)]:group-has-[textarea:focus]/composer:hidden"
    >
      <div className="flex min-w-0 items-center gap-1 px-1">
        <span title={capability} className="inline-flex h-7 min-w-0 items-center gap-1 px-2 text-aux text-muted-foreground">
          <Cpu aria-hidden className="size-3.5 shrink-0" />
          <span className="truncate"><span className="sr-only @md:not-sr-only">{t("text")} · </span>{status}</span>
        </span>
        <a href="#/library" aria-label={t("library")} title={t("library")} className={chip}>
          <Folder aria-hidden />
          <span className="hidden @md:inline">{t("library")}</span>
        </a>
        <div className="ml-auto flex shrink-0 items-center gap-1">
          <Popover open={open} onOpenChange={setOpen}>
            <PopoverTrigger asChild>
              <button type="button" aria-label={t("tasks")} title={t("tasks")} data-quick-tasks className={chip}>
                <ListChecks aria-hidden />
                <span className="hidden @md:inline">{t("tasks")}</span>
              </button>
            </PopoverTrigger>
            <PopoverContent
              side="top"
              align="end"
              sideOffset={8}
              collisionPadding={12}
              aria-label={t("tasks")}
              onOpenAutoFocus={event => {
                event.preventDefault();
                (event.currentTarget as HTMLElement).focus();
              }}
              className="max-h-[min(32rem,var(--radix-popover-content-available-height))] w-88 max-w-[calc(100vw-1.5rem)] gap-0 overflow-hidden rounded-12 p-1 shadow-10"
            >
              <TaskList tasks={app.view.snapshot?.tasks} selected={app.targetTask ?? null} open={id => {
                setOpen(false);
                app.selectTask(id);
              }} />
            </PopoverContent>
          </Popover>
        </div>
      </div>
    </div>
  );
}
