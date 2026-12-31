import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  Cpu,
  Folder,
  ListChecks,
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";
import { LayerFooter } from "../tasks/QuickListParts";
import { TaskList } from "../tasks/TaskList";

export type ConciergeQuickBarProps = {
  app: SessionController;
  onOpenTask?: (taskId: string) => void;
  onOpenTasks?: () => void;
};

const chip =
  "touch-target inline-flex h-7 cursor-pointer items-center justify-center gap-1 rounded-8 px-2 text-aux text-muted-foreground outline-none outline-1 outline-transparent transition-colors select-none hover:bg-surface-hover hover:text-foreground focus-visible:outline-solid focus-visible:outline-ring/50 data-[state=open]:bg-surface-hover data-[state=open]:text-foreground [&_svg]:size-3.5 [&_svg]:shrink-0";

// The desktop contract exposes text availability, not a switchable model.
export function ConciergeQuickBar({ app, onOpenTask, onOpenTasks }: ConciergeQuickBarProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const text = app.features(null)?.text.state;
  const status = t(
    text === "available" ? "available" : text === "denied" ? "pa.feature.denied" : "pa.feature.checking",
  );
  const capability = t("text") + " · " + status;
  const tasksNeedYou =
    app.view.snapshot?.tasks.some((task) => task.state === "waiting") ?? false;

  const openTask = (taskId: string) => {
    setOpen(false);
    if (onOpenTask) onOpenTask(taskId);
    else app.selectTask(taskId);
  };

  return (
    <div
      role="toolbar"
      aria-label={t("compose")}
      data-concierge-quick-bar
      className="@container pointer-events-auto mt-1 max-md:[@media(hover:none)]:group-has-[textarea:focus]/composer:hidden"
    >
      <div className="flex min-w-0 items-center gap-1 px-1">
        <span
          title={capability}
          className="inline-flex h-7 min-w-0 items-center gap-1 px-2 text-aux text-muted-foreground"
        >
          <Cpu aria-hidden className="size-3.5 shrink-0" />
          <span className="truncate">
            <span className="sr-only @md:not-sr-only">{t("text")} · </span>
            {status}
          </span>
        </span>
        <a href="#/library" aria-label={t("library")} title={t("library")} className={chip}>
          <Folder aria-hidden />
          <span className="hidden @md:inline">{t("library")}</span>
        </a>
        <div className="ml-auto flex shrink-0 items-center gap-1">
          <Popover open={open} onOpenChange={setOpen}>
            <PopoverTrigger asChild>
              <button
                type="button"
                aria-label={t("tasks")}
                title={t("tasks")}
                aria-description={tasksNeedYou ? t("states.waiting") : undefined}
                data-quick-tasks
                className={chip}
              >
                <span className="relative flex">
                  <ListChecks aria-hidden />
                  {tasksNeedYou && (
                    <span
                      aria-hidden
                      data-quick-tasks-dot
                      className="absolute -top-1 -right-1 size-2 rounded-full bg-warning ring-2 ring-chat-canvas"
                    />
                  )}
                </span>
                <span className="hidden @md:inline">{t("tasks")}</span>
              </button>
            </PopoverTrigger>
            <PopoverContent
              side="top"
              align="end"
              sideOffset={8}
              collisionPadding={12}
              aria-label={t("tasks")}
              data-quick-layer
              // Focus goes to the layer, not into its first field, so a phone's
              // keyboard stays down.
              onOpenAutoFocus={(event) => {
                event.preventDefault();
                (event.currentTarget as HTMLElement).focus();
              }}
              // Focus moved to another entry's layer stays there: brought back here,
              // it would close that one.
              onCloseAutoFocus={(event) => {
                if (document.querySelector("[data-concierge-quick-bar] [data-state=open]")) {
                  event.preventDefault();
                }
              }}
              className="max-h-[min(32rem,var(--radix-popover-content-available-height))] w-88 max-w-[calc(100vw-1.5rem)] gap-0 overflow-hidden rounded-12 p-0 shadow-10"
            >
              <TaskList
                tasks={app.view.snapshot?.tasks}
                selected={app.targetTask ?? null}
                open={openTask}
              />
              {onOpenTasks && (
                <LayerFooter
                  onClick={() => {
                    setOpen(false);
                    onOpenTasks();
                  }}
                >
                  <span>{t("tasks")}</span>
                </LayerFooter>
              )}
            </PopoverContent>
          </Popover>
        </div>
      </div>
    </div>
  );
}
