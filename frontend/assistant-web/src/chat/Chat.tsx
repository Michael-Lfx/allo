import { ChatHeaderActions } from "./ChatHeaderActions";
import { WorkingFoldersField } from "./ChatSettingsFields";
import { ModelSelectorMenu } from "./composer/ModelSelectorMenu";
import { ReasoningEffortMenu } from "./composer/ReasoningEffortMenu";
import { Dialog, DialogTitle, DialogDescription, Settings } from "@flowy/design-system";
import {ViewedChats} from "../shell/ChatSearchDialog";
import {useContext} from "react";
import { cn } from "@flowy/design-system";
import { ConciergeHeaderStatus } from "./ConciergeHeaderStatus";
import { DraftGreeting } from "./ChatEmptyState";
import { ConciergeEmptyState } from "./ConciergeEmptyState";
import { PinnedMessagesProvider, usePinnedMessagesState } from "./pin/pinned-messages";
import { PinnedMessageTab } from "./pin/PinnedMessageTab";
import { jumpToMessage } from "./reply/thread-anchor";
import { HOLD_STICK_EVENT } from "./use-stick-to-bottom";
import { useRef, useEffect, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import type { SessionController } from "../assistant-api/session";
import type { Transcript } from "../assistant-api/transcript";
import { MessageList } from "./MessageList";
import { TaskChatCard } from "../tasks/TaskChatCard";
import { ChatComposer } from "./ChatComposer";

import { ReplyDraftProvider, useReplyDraftState } from "./reply/reply-draft";

export function Chat({app,taskId=null}:{app:SessionController;taskId?:string|null}) {
  const {t} = useTranslation();
  const [chat,setChat] = useState<Transcript>();
  const tasks = app.view.snapshot?.tasks;
  const task = tasks?.find(item=>item.taskId===taskId);
  const confirmed = !taskId || !!task;
  const viewed=useContext(ViewedChats);
  useEffect(()=>{
    const current=app.openChat(taskId);
    setChat(current);
    if (current) viewed?.add(current);
  },[app,taskId,confirmed,app.inputs,viewed]);
  if (!chat || chat.taskId!==taskId || !app.inputs || !confirmed) return <p role="status" className="px-3 py-2 text-ui text-muted-foreground">{t("unconfirmed")}</p>;
  return <ChatBody key={JSON.stringify(taskId)} app={app} chat={chat}/>;
}

function ChatBody({app, chat}:{app:SessionController;chat:Transcript}) {
  const {taskId}=chat;
  const {t} = useTranslation();
  const [settings, setSettings] = useState(false);
  const panel = useRef<HTMLDivElement>(null);
  const pinned = usePinnedMessagesState(JSON.stringify(taskId));
  const draft = useReplyDraftState({
    chatId: JSON.stringify(taskId),
    sessionId: JSON.stringify(taskId),
    jump(messageId) {
      const target = Array.from(panel.current?.querySelectorAll<HTMLElement>("[data-chat-card-message]") ?? [])
        .find(node => node.dataset.chatCardMessage === messageId);
      if (!target) return;
      target.dispatchEvent(new CustomEvent(HOLD_STICK_EVENT, { bubbles: true }));
      target.tabIndex = -1;
      target.focus({ preventScroll: true });
      target.scrollIntoView({ block: "center" });
    },
    focusComposer: () => panel.current?.querySelector<HTMLTextAreaElement>(".composer textarea")?.focus(),
  });
  const task=app.view.snapshot?.tasks.find(item=>item.taskId===taskId);
  const blankPage=useSyncExternalStore(chat.subscribe,()=>{
    const {loading,unavailable,messages,previews,next}=chat.view;
    return taskId===null && !loading && !unavailable && !next && !messages.length && !previews.length;
  });
  if (!app.inputs) return null;
  return (
    <ReplyDraftProvider value={draft}>
    <PinnedMessagesProvider value={pinned}>
    <div ref={panel} className="chat-panel @container/chat relative flex h-full min-h-0 min-w-0 overflow-hidden bg-chat-canvas [--background:var(--chat-canvas)]">
      <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
        {!task && <>
          <ConciergeHeaderStatus/>
          <div className="absolute right-3 top-[var(--control-header-pt)] z-10">
            <ChatHeaderActions menu={{sections:[[
              {key:"settings", icon:<Settings/>, label:t("nav.settings"), run:() => setSettings(true)},
            ]]}} />
          </div>
          <Dialog className="space-y-4 p-5" open={settings} onClose={() => setSettings(false)} ariaLabel={t("nav.settings")}>
            <DialogTitle>{t("nav.settings")}</DialogTitle>
            <DialogDescription>{t("chat:concierge.connect.notConnected")}</DialogDescription>
            <WorkingFoldersField folders={[]} loading={false} disabled canEdit />
            <div className="flex flex-wrap gap-2">
              <ModelSelectorMenu />
              <ReasoningEffortMenu />
            </div>
          </Dialog>
        </>}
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
          {pinned && pinned.pins.length > 0 ? (
            <div className="mb-2 flex">
              <PinnedMessageTab pinned={pinned} onJump={id => jumpToMessage(panel.current, id)} />
            </div>
          ) : null}
          <ChatComposer key={JSON.stringify(taskId)} app={app} chat={chat} queue={app.inputs}/>
          {blankPage && <div aria-hidden data-draft-center-spacer className="hidden flex-auto md:block" />}
        </div>
      </div>
    </div>
    </PinnedMessagesProvider>
    </ReplyDraftProvider>
  );
}
