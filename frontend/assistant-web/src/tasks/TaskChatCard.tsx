import { useSyncExternalStore } from "react";
import { Button } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import type { InputQueue,Intent } from "../assistant-api/inputs";
import { actions, bindTask, type Task } from "../assistant-api/task";
import { ApprovalCard } from "./ApprovalCard";
import { QuestionCard } from "./QuestionCard";
import { SettledCard } from "./SettledCard";

export function TaskChatCard({task,queue}:{task:Task;queue:InputQueue}) {
  const {t}=useTranslation();
  const current=useSyncExternalStore(queue.subscribe,()=>queue.get(task.taskId));
  const kinds=actions(task);
  const blocked=current?.status==="pending" || current?.status==="unknown";
  const waiting=task.state==="waiting" ? task.waiting : null;
  const answered=waiting && kinds.length>0 && queue.answered(bindTask(task,kinds[0]));
  function act(kind:Intent["kind"]) {
    if (!blocked && kinds.includes(kind)) void queue.submit(bindTask(task,kind));
  }
  return <div className="task-facts">
    <strong>{t("states."+task.state)}</strong>
    <span>{t("version")} {task.revision} · {t("received")} {task.received}</span>
    {BigInt(task.revision)>BigInt(task.received) && <p>{t("awaitReceipt")}</p>}
    {task.progress && <p>{task.progress}</p>}
    {answered ? <SettledCard/> : waiting?.kind==="approval" && kinds.includes("approve") ?
      <ApprovalCard prompt={waiting.prompt} disabled={blocked} answer={act}/> :
      waiting?.kind==="information" && <QuestionCard prompt={waiting.prompt}/>}
    {kinds.filter(k=>k==="pause"||k==="stop"||k==="resume").map(kind=>
      <Button key={kind} variant="outline" disabled={blocked} onClick={()=>act(kind)}>{t("action."+kind)}</Button>)}
  </div>;
}
