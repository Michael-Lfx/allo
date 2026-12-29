import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { SessionController } from "../assistant-api/session";
import { TaskList } from "./TaskList";
import { Chat } from "./Chat";
import { ToolWorkspace } from "./ToolWorkspace";

export function FreeGrid({app}:{app:SessionController}) {
  const {t}=useTranslation();
  const [selected,select]=useState<string|null>(app.targetTask??null);
  useEffect(()=>{app.targetTask=undefined;},[app]);
  const {snapshot,capabilities}=app.view;
  const task=snapshot?.tasks.find(item=>item.taskId===selected);
  const text=capabilities?.features.text.state;
  return <div className="free-grid" data-open={!!task}>
    <div className="chat-page">
      <div className="chat-context">
        <span>{t("text")} · {t(text==="available"?"available":text==="denied"?"pa.feature.denied":"pa.feature.checking")}</span>
        <TaskList tasks={snapshot?.tasks} selected={selected} open={select}/>
      </div>
      <Chat app={app}/>
    </div>
    {task && <ToolWorkspace key={task.taskId} task={task} app={app} close={()=>select(null)}/>}
  </div>;
}
