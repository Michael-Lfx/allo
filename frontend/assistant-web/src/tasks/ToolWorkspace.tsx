import { Button, ChevronLeft } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import type { SessionController } from "../assistant-api/session";
import type { Task } from "../assistant-api/task";
import { Chat } from "../chat/Chat";

export function ToolWorkspace({app,task,close}:{app:SessionController;task:Task;close:()=>void}) {
  const {t}=useTranslation();
  return <aside aria-label={task.title} className="task-workspace">
    <Button variant="ghost" onClick={close}><ChevronLeft/>{t("backChat")}</Button>
    <Chat app={app} taskId={task.taskId}/>
  </aside>;
}
