import { useTranslation } from "react-i18next";
import { cn } from "@flowy/design-system";
import type { Task } from "../assistant-api/task";
import { TaskGlyph } from "./TaskGlyph";
import { QuickListNote } from "./QuickListParts";

export function QuickTaskList({ tasks, selected, open }: {
  tasks: Task[] | undefined;
  selected: string | null;
  open: (id: string) => void;
}) {
  const { t } = useTranslation();
  if (!tasks?.length) return <QuickListNote>{tasks ? t("empty") : t("unconfirmed")}</QuickListNote>;

  // PA has no separate task panel. Keep every snapshot row in its original order.
  return (
    <ul aria-label={t("tasks")} className="task-list min-h-0 overflow-y-auto overscroll-contain p-1">
      {tasks.map((task) => (
        <li key={task.taskId} data-task-list-row={task.taskId} data-quick-task={task.state}>
          <button
            type="button"
            aria-pressed={selected === task.taskId}
            onClick={() => open(task.taskId)}
            className="touch-row flex w-full text-left aria-pressed:bg-surface-muted min-w-0 items-center gap-3 rounded-8 px-2 py-2 outline-none outline-1 -outline-offset-1 outline-transparent transition-colors hover:bg-surface-hover focus-visible:outline-solid focus-visible:outline-ring/50"
          >
            <span className="flex shrink-0">
              <TaskGlyph state={task.state} />
            </span>
            <span className="min-w-0 flex-1">
              <span className="block truncate text-ui text-foreground">{task.title}</span>
              <span
                className={cn(
                  "block truncate text-aux",
                  task.state === "waiting" ? "text-warning" : "text-muted-foreground",
                )}
              >
                {t("states." + task.state)} · {t("version")} {task.revision}
                {BigInt(task.received) < BigInt(task.revision) && " · " + t("awaitReceipt")}
              </span>
            </span>
          </button>
        </li>
      ))}
    </ul>
  );
}
