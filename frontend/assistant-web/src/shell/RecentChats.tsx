import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { IconButton, X, TooltipProvider, ScrollArea } from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";
import { LINK_CLASS, ACTIVE_CLASS, IDLE_CLASS } from "./sidebar-shared";
export interface RecentChatsProps {
  app: SessionController;
  dismiss?: () => void;
  /** Extra buttons after the list's own, such as the shell's collapse control. */
  headerControls?: ReactNode;
  /** A control before the title, such as the phone drawer's way back to the rail. */
  headerLeading?: ReactNode;
  /** Sit closer to the top, where a title bar above already holds the window's edge. */
  belowTitlebar?: boolean;
}

// The sidebar's second column: the header stays put while the list scrolls.
export function RecentChats({
  app,
  dismiss,
  headerControls,
  headerLeading,
  belowTitlebar = false,
}: RecentChatsProps) {
  const { t } = useTranslation();
  const title = t("tasks");
  const compactHeader = false;
  const tasks = app.view.snapshot?.tasks;
  return (
    <TooltipProvider delayDuration={300} skipDelayDuration={0}>
      <div className="flex min-h-0 flex-1 flex-col">
        {/* Centred 28px from the top, the line the rail's logo and a chat's
            header sit on too. A compact header's 28px rows end 6px above
            New topic: the list moves up under the header's empty foot. */}
        <div
          className={`flex shrink-0 items-center justify-between pl-[var(--row-px-sm)] pr-3 ${belowTitlebar ? "pt-2 pb-3" : compactHeader ? "-mb-2 h-14" : "h-14"}`}
        >
          <div className={`flex min-w-0 items-center gap-1 ${compactHeader ? "h-7" : "h-10"}`}>
            {headerLeading}
            <span
              className={`truncate text-section text-foreground ${headerLeading ? "" : "pl-3"}`}
            >
              {title}
            </span>
          </div>
          <div className={`flex shrink-0 items-center gap-1 ${compactHeader ? "h-7" : "h-10"}`}>
            {dismiss && <IconButton label={t("shell.close")} icon={<X />} onClick={dismiss} />}
            {headerControls}
          </div>
        </div>
        <div className="flex min-h-0 flex-1 flex-col">
          <ScrollArea
            className="min-h-0 flex-1"
            viewportClassName={`px-2 pb-3 ${compactHeader ? "pt-0" : "pt-2"}`}
          >
            <div className="flex flex-col gap-[var(--row-gap)]">
              <button
                type="button"
                aria-pressed={!app.targetTask}
                className={LINK_CLASS + " " + (!app.targetTask ? ACTIVE_CLASS : IDLE_CLASS)}
                onClick={() => {
                  app.selectTask();
                  dismiss?.();
                }}
              >
                {t("chat")}
              </button>
              {tasks?.map((task) => (
                <button
                  type="button"
                  key={task.taskId}
                  aria-pressed={app.targetTask === task.taskId}
                  className={
                    LINK_CLASS + " " + (app.targetTask === task.taskId ? ACTIVE_CLASS : IDLE_CLASS)
                  }
                  onClick={() => {
                    app.selectTask(task.taskId);
                    dismiss?.();
                  }}
                >
                  <span className="truncate">{task.title}</span>
                </button>
              ))}
            </div>
            {!tasks && <p role="status" className="px-[var(--row-px)] py-2 text-ui text-muted-foreground">{t("unconfirmed")}</p>}
          </ScrollArea>
        </div>
      </div>
    </TooltipProvider>
  );
}
