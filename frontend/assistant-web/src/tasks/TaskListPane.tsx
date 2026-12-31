import {Link} from "react-router-dom";
import { X } from "@flowy/design-system";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { IconButton } from "@flowy/design-system";
import { Sheet, SheetTitle } from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";
import { TaskList } from "./TaskList";

/**
 * Opens a Concierge chat's task list: in the side pane's tab, or in a
 * full-height sheet where the pane would take the whole width. Render `sheet`
 * once, outside any menu, so it outlives what opened it.
 */
export function useTaskList(chatId: string | null, app: SessionController,
  pane?: { compact: boolean; show: (id: string) => void; hide: () => void }) {
  const { t } = useTranslation("chat");
  const [sheetOpen, setSheetOpen] = useState(false);

  // The tab belongs to this chat: it goes when the chat does.
  const hide = pane?.hide;
  useEffect(() => () => hide?.(), [hide]);

  const open = () => {
    if (!chatId) return;
    if (!pane || pane.compact) setSheetOpen(true);
    else pane.show(chatId);
  };
  const close = () => setSheetOpen(false);
  const title = t("concierge.taskList.title");
  const sheet = chatId ? (
    <Sheet onCloseAutoFocus={() => document.querySelector<HTMLElement>("[data-quick-tasks]")?.focus({preventScroll:true})}
      open={sheetOpen} onClose={close} ariaLabel={title} widthClassName="w-full max-w-none">
      <div className="flex h-12 shrink-0 items-center gap-2 border-b border-border px-3 pt-safe">
        <SheetTitle className="flex-1 truncate text-title text-foreground">{title}</SheetTitle>
        <Link className="text-ui underline" to="/tasks">{t("concierge.quickBar.openTasks")}</Link>
        <IconButton size="sm" label={t("concierge.taskList.close")} icon={<X />} onClick={close} />
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto pb-safe">
        <TaskList variant="panel" tasks={app.view.snapshot?.tasks} queue={app.inputs}
          selected={app.targetTask ?? null} open={id => { app.selectTask(id); close(); }} />
      </div>
    </Sheet>
  ) : null;
  return { open, sheet, sheetOpen };
}
