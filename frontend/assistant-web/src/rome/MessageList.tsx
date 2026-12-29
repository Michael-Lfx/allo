import { useLayoutEffect, useRef, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@flowy/design-system";
import type { Transcript } from "../assistant-api/transcript";
import { Markdown } from "@flowy/design-system/markdown";
import { ConciergeTranscript } from "./ConciergeTranscript";

export function MessageList({chat}:{chat:Transcript}) {
  const {t}=useTranslation();
  const {messages,previews,next,loading,unavailable}=useSyncExternalStore(chat.subscribe,()=>chat.view);
  const scroller=useRef<HTMLDivElement>(null);
  const follow=useRef(true);
  useLayoutEffect(()=>{
    const node=scroller.current;
    if (node && follow.current) node.scrollTop=node.scrollHeight;
  },[messages,previews]);
  return <div ref={scroller} className="message-list" role="log" onScroll={event=>{
    const node=event.currentTarget;
    follow.current=node.scrollHeight-node.scrollTop-node.clientHeight<48;
  }}>
    {next && <Button variant="ghost" disabled={loading} onClick={()=>void chat.refresh(true)}>{t("older")}</Button>}
    {unavailable && <Button variant="outline" onClick={()=>void chat.refresh()}>{t("retryRead")}</Button>}
    <ConciergeTranscript messages={messages}/>
    {previews.map(item=><Markdown key={item.messageId} controls={false}>{item.text}</Markdown>)}
  </div>;
}
