import { useCallback, useContext, useState, useLayoutEffect, useRef, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { ProviderOutageNotice } from "./ProviderOutageNotice";
import { FileContext } from "../files/OutputsPanel";
import { ArrowUp, Button, ScrollArea, cn } from "@flowy/design-system";
import type { Transcript } from "../assistant-api/transcript";
import { HOLD_STICK_EVENT, useStickToBottom } from "./use-stick-to-bottom";
import { ConciergeTranscript } from "./ConciergeTranscript";
import { ChatCodeBlockStateContext } from "./ChatCodeBlock";

type ScrollPosition = Pick<HTMLElement, "scrollHeight" | "scrollTop">;

export function scrollTopAfterPrepend(before: ScrollPosition, after: ScrollPosition) {
  return before.scrollTop + Math.max(0, after.scrollHeight - before.scrollHeight);
}

export function MessageList({chat}:{chat:Transcript}) {
  const {t}=useTranslation();
  const {messages,previews,next,loading,unavailable}=useSyncExternalStore(chat.subscribe,()=>chat.view);
  const scroller=useRef<HTMLDivElement>(null);
  const app=useContext(FileContext);
  const visited=useRef(new Set<string>());
  const [missing,setMissing]=useState(false);
  const [paused,setPaused]=useState(false);
  const [folds] = useState(() => new Map<string, boolean>());
  const pending = useRef<ScrollPosition | null>(null);
  const last = messages.at(-1);
  const previousLast = useRef(last?.messageId);
  const {contentRef,scrollRef,isAtBottom,scrollToBottom}=useStickToBottom({
    initialStuck: app?.anchor?.taskId!==chat.taskId,
  });
  // Reading position is local to this mounted transcript. A replaced page
  // has no shared boundary, so it cannot be counted as incoming messages.
  const [readThrough, setReadThrough] = useState(last?.messageId);
  const boundary = messages.findIndex(message => message.messageId === readThrough);
  const unread = !isAtBottom && boundary >= 0 ? messages.slice(boundary + 1) : [];
  useLayoutEffect(() => {
    if (!loading && (isAtBottom || boundary < 0 || last?.origin === "user")) {
      setReadThrough(last?.messageId);
    }
  }, [loading, isAtBottom, boundary, last]);
  useLayoutEffect(() => {
    if (loading) return;
    const node = scroller.current;
    if (node && pending.current && !unavailable) {
      node.scrollTop = scrollTopAfterPrepend(pending.current, node);
    } else if (last?.origin === "user" && previousLast.current !== last.messageId && !app?.anchor) {
      scrollToBottom("auto");
    }
    pending.current = null;
    previousLast.current = last?.messageId;
  }, [loading, messages, last, unavailable, app, scrollToBottom]);
  const loadOlder = () => {
    const node = scroller.current;
    if (node) pending.current = { scrollTop: node.scrollTop, scrollHeight: node.scrollHeight };
    void chat.refresh(true);
  };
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
      if (!window.matchMedia("(prefers-reduced-motion: reduce)").matches) {
        target.animate([{backgroundColor:"var(--surface-hover)"},{backgroundColor:"transparent"}],1200);
      }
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
  },[app,app?.anchor,messages,next,loading,unavailable,chat,paused]);
  return (
    <div data-message-list className="relative z-0 flex min-h-0 flex-1 flex-col overflow-clip">
      <ScrollArea
        className="min-h-0 flex-1"
        viewportRef={attachScroller}
        viewportProps={{
          "data-chat-scroller": "", role: "log", "aria-relevant": "additions",
          "aria-busy": loading || previews.length > 0 || undefined,
        }}
        viewportClassName={cn("message-list relative overscroll-contain [&>div]:!flex [&>div]:min-h-full [&>div]:flex-col",
          chat.taskId === null && "concierge-header-clear")}
      >
        <div ref={contentRef}>
          {(missing || paused || next) && (
            <div className="flex flex-wrap items-center gap-2 px-3 pt-3 @lg/chat:px-6">
              {missing && <p role="status" className="text-ui text-muted-foreground">{t("missingSource")}</p>}
              {paused && <Button onClick={()=>{visited.current.clear();setPaused(false);}}>{t("continueSource")}</Button>}
              {next && !paused && <Button variant="ghost" disabled={loading} onClick={loadOlder}>{t("older")}</Button>}
            </div>
          )}
          {unavailable && <ProviderOutageNotice retry={()=>void chat.refresh()}/>}
          <ChatCodeBlockStateContext.Provider value={folds}>
            <ConciergeTranscript firstUnread={unread[0]?.messageId} messages={messages} previews={previews}/>
          </ChatCodeBlockStateContext.Provider>
        </div>
      </ScrollArea>
      {!isAtBottom && (
        <button type="button" data-jump-to-latest data-unread-count={unread.length}
          aria-label={t("message.latest", "View latest")}
          className="absolute bottom-3 left-1/2 flex h-8 min-w-8 -translate-x-1/2 items-center justify-center gap-1 rounded-full border border-border bg-surface px-2 text-aux shadow-4"
          onClick={() => scrollToBottom("auto")}>
          <ArrowUp aria-hidden className="size-4 rotate-180" />
          {unread.length > 0 && t("chat:unread.countLabel", { total: unread.length })}
        </button>
      )}
    </div>
  );
}
