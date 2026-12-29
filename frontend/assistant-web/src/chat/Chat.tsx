import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { SessionController } from "../assistant-api/session";
import type { Transcript } from "../assistant-api/transcript";
import { MessageList } from "./MessageList";
import { TaskChatCard } from "../tasks/TaskChatCard";
import { ChatComposer } from "./ChatComposer";

export function Chat({app,taskId=null}:{app:SessionController;taskId?:string|null}) {
  const {t} = useTranslation();
  const [chat,setChat] = useState<Transcript>();
  const tasks = app.view.snapshot?.tasks;
  const task = tasks?.find(item=>item.taskId===taskId);
  const confirmed = !taskId || !!task;
  useEffect(()=>{setChat(app.openChat(taskId));},[app,taskId,confirmed,app.inputs]);
  if (!chat || chat.taskId!==taskId || !app.inputs || !confirmed) return <p>{t("unconfirmed")}</p>;
  return <div className="chat-panel">
    <header><h1>{task?.title ?? t("chat")}</h1></header>
    {task && <TaskChatCard task={task} queue={app.inputs}/>}
    <MessageList chat={chat}/>
    <ChatComposer key={JSON.stringify(taskId)} app={app} chat={chat} queue={app.inputs}/>
  </div>;
}
