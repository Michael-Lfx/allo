import { useState } from "react";
import type { Task } from "../assistant-api/task";
import { useTranslation } from "react-i18next";
import { QuickTaskList } from "./QuickTaskList";
import { TaskGlyph } from "./TaskGlyph";
import { groupTasksForList } from "./tool-tasks";

interface TaskListProps {
  tasks:Task[]|undefined;
  selected:string|null;
  open:(id:string)=>void;
  variant?:"panel"|"quick";
  onOpenAll?:()=>void;
}

export function TaskList({tasks,selected,open,variant="quick",onOpenAll}:TaskListProps) {
  const {t}=useTranslation();
  const [expanded,setExpanded]=useState(true);
  if (variant==="quick") return <>
    <QuickTaskList tasks={tasks} selected={selected} open={open}/>
    {!!tasks?.length && onOpenAll && <button type="button" data-task-list-open-all className="w-full py-2 text-ui"
      onClick={onOpenAll}>{t("tasks")}</button>}
  </>;
  if (!tasks?.length) return (
    <p role="status" className="px-3 py-2 text-ui text-muted-foreground">
      {tasks ? t("empty") : t("unconfirmed")}
    </p>
  );
  const row=(task:Task)=><div key={task.taskId} data-task-list-row={task.taskId}>
    <button type="button" className="flex min-h-12 w-full items-center gap-3 rounded-12 px-3 py-2 text-left hover:bg-surface-hover aria-pressed:bg-surface-muted"
      aria-pressed={selected===task.taskId} onClick={()=>open(task.taskId)}>
      <TaskGlyph state={task.state}/>
      <span className="min-w-0 flex-1">
        <span className="block truncate text-ui text-foreground">{task.title}</span>
        <small className="block truncate text-aux text-muted-foreground">{t("states."+task.state)} · {t("version")} {task.revision}
          {BigInt(task.received)<BigInt(task.revision) && " · "+t("awaitReceipt")}</small>
      </span>
    </button>
  </div>;
  return (
    <div className="task-list" aria-label={t("tasks")}>
      {groupTasksForList(tasks).map(group=>
        <section className="shrink-0" key={group.key} data-task-list-group={group.key}>
          {group.key==="ended" ? <button type="button" aria-expanded={expanded} onClick={()=>setExpanded(!expanded)}
            className="px-3 py-1 text-aux text-muted-foreground">{t("taskGroups.ended")} ({group.tasks.length})</button>
            : <div className="px-3 py-1 text-aux text-muted-foreground">{t("taskGroups."+group.key)}</div>}
          {(group.key!=="ended" || expanded) && group.tasks.map(row)}
        </section>)}
    </div>
  );
}
