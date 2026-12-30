import { useCallback, useContext, useState, useLayoutEffect, useRef, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { ProviderOutageNotice } from "./ProviderOutageNotice";
import { FileContext } from "../files/OutputsPanel";
import { Button, ScrollArea } from "@flowy/design-system";
import type { Transcript } from "../assistant-api/transcript";
import { HOLD_STICK_EVENT, useStickToBottom } from "./use-stick-to-bottom";
import { ConciergeTranscript } from "./ConciergeTranscript";

export function MessageList({chat}:{chat:Transcript}) {
  const {t}=useTranslation();
  const {messages,previews,next,loading,unavailable}=useSyncExternalStore(chat.subscribe,()=>chat.view);
  const scroller=useRef<HTMLDivElement>(null);
  const app=useContext(FileContext);
  const visited=useRef(new Set<string>());
  const [missing,setMissing]=useState(false);
  const [paused,setPaused]=useState(false);
  const {contentRef,scrollRef}=useStickToBottom({
    initialStuck: app?.anchor?.taskId!==chat.taskId,
  });
  const attachScroller=useCallback((node:HTMLDivElement|null)=>{
    scroller.current=node;
    scrollRef(node);
  },[scrollRef]);
  useLayoutEffect(()=>{
    if (!app?.anchor || chat.taskId!==app.anchor.taskId || loading || paused) return;
    const {messageId,uploadId}=app.anchor;
    const exact=messages.some(m=>m.messageId===messageId &&
      (!uploadId || (m.origin==="user" && m.uploadIds.includes(uploadId))));
    const target=Array.from(scroller.current?.querySelectorAll<HTMLElement>("[data-chat-card-message]")??[])
      .find(element=>exact && element.dataset.chatCardMessage===messageId);
    if(target) {
      target.dispatchEvent(new CustomEvent(HOLD_STICK_EVENT,{bubbles:true}));
      target.tabIndex=-1;
      target.focus({preventScroll:true});
      target.scrollIntoView({block:"center"});
      app.anchor=undefined;
    } else if (unavailable) {
      visited.current.clear();
    } else if (next && !visited.current.has(next)) {
      if (visited.current.size>=20) { setPaused(true); return; }
      visited.current.add(next);
      void chat.refresh(true);
    } else {
      setMissing(true);
      app.anchor=undefined;
    }
  },[app,messages,next,loading,unavailable,chat,paused]);
  return (
    <div data-message-list className="relative z-0 flex min-h-0 flex-1 flex-col overflow-clip">
      <ScrollArea
        className="min-h-0 flex-1"
        viewportRef={attachScroller}
        viewportProps={{
          "data-chat-scroller": "", role: "log", "aria-relevant": "additions",
          "aria-busy": loading || previews.length > 0 || undefined,
        }}
        viewportClassName="message-list relative overscroll-contain [&>div]:!flex [&>div]:min-h-full [&>div]:flex-col"
      >
        <div ref={contentRef}>
          {missing && <p role="status">{t("missingSource")}</p>}
          {paused && <Button onClick={()=>{visited.current.clear();setPaused(false);}}>{t("continueSource")}</Button>}
          {next && !paused && <Button variant="ghost" disabled={loading} onClick={()=>void chat.refresh(true)}>{t("older")}</Button>}
          {unavailable && <ProviderOutageNotice retry={()=>void chat.refresh()}/>}
          <ConciergeTranscript messages={messages} previews={previews}/>
        </div>
      </ScrollArea>
    </div>
  );
}
