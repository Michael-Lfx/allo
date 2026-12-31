import { cn } from "@flowy/design-system";
import { ConciergeHeaderStatus } from "./ConciergeHeaderStatus";
import { DraftGreeting } from "./ChatEmptyState";
import { ConciergeEmptyState } from "./ConciergeEmptyState";
import { useEffect, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import type { SessionController } from "../assistant-api/session";
import type { Transcript } from "../assistant-api/transcript";
import { MessageList } from "./MessageList";
import { TaskChatCard } from "../tasks/TaskChatCard";
import { ChatComposer } from "./ChatComposer";

import { ReplyContext, type Quote } from "./reply/context";

export function Chat({app,taskId=null}:{app:SessionController;taskId?:string|null}) {
  const {t} = useTranslation();
  const [chat,setChat] = useState<Transcript>();
  const tasks = app.view.snapshot?.tasks;
  const task = tasks?.find(item=>item.taskId===taskId);
  const confirmed = !taskId || !!task;
  useEffect(()=>{setChat(app.openChat(taskId));},[app,taskId,confirmed,app.inputs]);
  if (!chat || chat.taskId!==taskId || !app.inputs || !confirmed) return <p role="status" className="px-3 py-2 text-ui text-muted-foreground">{t("unconfirmed")}</p>;
  return <ChatBody key={JSON.stringify(taskId)} app={app} chat={chat}/>;
}

function ChatBody({app, chat}:{app:SessionController;chat:Transcript}) {
  const {taskId}=chat;
  const [quote, select] = useState<Quote | null>(null);
  const task=app.view.snapshot?.tasks.find(item=>item.taskId===taskId);
  const blankPage=useSyncExternalStore(chat.subscribe,()=>{
    const {loading,unavailable,messages,previews,next}=chat.view;
    return taskId===null && !loading && !unavailable && !next && !messages.length && !previews.length;
  });
  if (!app.inputs) return null;
  return (
    <ReplyContext.Provider value={{quote, select}}>
    <div className="chat-panel @container/chat relative flex h-full min-h-0 min-w-0 overflow-hidden bg-chat-canvas [--background:var(--chat-canvas)]">
      <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
        {!task && <ConciergeHeaderStatus/>}
        {task && <>
          <header className="shrink-0 px-3 py-2 @lg/chat:px-6">
            <h1 className="line-clamp-2 text-section wrap-anywhere">{task.title}</h1>
          </header>
          <TaskChatCard task={task} queue={app.inputs}/>
        </>}
        <div className={cn(
          "@container/transcript relative flex min-h-0 flex-1 flex-col",
          // Keep the upstream empty state intact and align its outer inset with the composer.
          blankPage && "concierge-header-clear overflow-y-auto [&>:first-child]:px-3 @lg/chat:[&>:first-child]:px-6",
        )}>
          {blankPage ? (
            <ConciergeEmptyState greeting={<DraftGreeting name={app.view.session?.profile?.displayName ?? ""}/>}/>
          ) : <MessageList key={"history:" + JSON.stringify(taskId)} chat={chat}/>}
          <ChatComposer key={JSON.stringify(taskId)} app={app} chat={chat} queue={app.inputs}/>
          {blankPage && <div aria-hidden data-draft-center-spacer className="hidden flex-auto md:block" />}
        </div>
      </div>
    </div>
    </ReplyContext.Provider>
  );
}
