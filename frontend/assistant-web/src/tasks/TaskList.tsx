import type { Task } from "../assistant-api/task";
import { useTranslation } from "react-i18next";

export function TaskList({tasks,selected,open}:{tasks:Task[]|undefined;selected:string|null;open:(id:string)=>void}) {
  const {t}=useTranslation();
  if (!tasks) return <p>{t("unconfirmed")}</p>;
  if (!tasks.length) return <p>{t("empty")}</p>;
  return <div className="task-list" aria-label={t("tasks")}>
    {tasks.map(task=><button type="button" key={task.taskId} aria-pressed={selected===task.taskId}
      onClick={()=>open(task.taskId)}>
      <span>{task.title}</span>
      <small>{t("states."+task.state)} · {t("version")} {task.revision}
        {BigInt(task.received)<BigInt(task.revision) && " · "+t("awaitReceipt")}</small>
    </button>)}
  </div>;
}
