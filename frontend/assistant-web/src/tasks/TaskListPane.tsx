import { PageShell, PageBody, PageHeader } from "../shell/PageShell";
import { useState } from "react";
import { useNavigate } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { Button, Ellipsis, Input, Popover, PopoverContent, PopoverTrigger } from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";
import { groupTasksForList } from "./tool-tasks";
import { TaskGlyph } from "./TaskGlyph";

const states = ["queued", "running", "waiting", "paused", "stopped", "failed", "finished", "unknown"];

export function TaskListPane({ app }: { app: SessionController }) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const [search, setSearch] = useState("");
  const [state, setState] = useState("");
  const tasks = app.view.snapshot?.tasks;
  const query = search.trim().toLowerCase();
  const results = tasks?.filter(task => (!state || task.state === state) &&
    [task.title, task.progress].some(value => value?.toLowerCase().includes(query)));
  return (
    <PageShell><PageBody><section data-task-center className="space-y-5">
      <PageHeader title={t("tasks")} />
      <div className="flex items-center gap-2">
        <Input type="search" className="min-w-0 flex-1" aria-label={t("routines:searchTasks")}
          placeholder={t("routines:searchTasks")} value={search} onChange={e => setSearch(e.target.value)} />
        <select className="max-w-[45%] rounded-8 border border-border bg-surface p-2 text-ui"
          value={state} aria-label={t("routines:allStates")} onChange={e => setState(e.target.value)}>
          <option value="">{t("routines:allStates")}</option>
          {states.map(key => <option key={key} value={key}>{t("states." + key)}</option>)}
        </select>
      </div>
      {!results?.length && <p role="status">{t(tasks ? "empty" : "unconfirmed")}</p>}
      {groupTasksForList(results ?? []).map(group => (
        <details open key={group.key}>
          <summary className="cursor-pointer pb-2 text-aux text-muted-foreground">
            {t("taskGroups." + group.key)} · {group.tasks.length}
          </summary>
          {group.tasks.map(task => (
            <div key={task.taskId} data-task-list-row={task.taskId}
              className="flex items-center gap-2 rounded-12 px-2 hover:bg-surface-hover">
              <button type="button" className="flex min-w-0 flex-1 items-center gap-3 py-3 text-left"
                onClick={() => { app.selectTask(task.taskId); navigate("/"); }}>
                <TaskGlyph state={task.state} />
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-ui font-medium">{task.title}</span>
                  <span className="block truncate text-aux text-muted-foreground">
                    {t("states." + task.state)} · v{task.revision}
                    {BigInt(task.received) < BigInt(task.revision) && " · " + t("awaitReceipt")}
                    {task.progress && " · " + task.progress}
                  </span>
                </span>
              </button>
              <Popover>
                <PopoverTrigger asChild>
                  <Button variant="ghost" size="icon-sm" aria-label={t("routines:actions")}><Ellipsis /></Button>
                </PopoverTrigger>
                <PopoverContent className="grid w-52 gap-1 p-2">
                  <Button disabled variant="ghost">{t("routines:rename")}</Button>
                  <Button disabled variant="ghost">{t("routines:archive")}</Button>
                  <p className="px-2 text-aux text-muted-foreground">{t("routines:actionsUnavailable")}</p>
                </PopoverContent>
              </Popover>
            </div>
          ))}
        </details>
      ))}
    </section></PageBody></PageShell>
  );
}
