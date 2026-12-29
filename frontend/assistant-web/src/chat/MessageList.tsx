import { useContext, useState, useLayoutEffect, useRef, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { ProviderOutageNotice } from "./ProviderOutageNotice";
import { FileContext } from "../files/OutputsPanel";
import { Button } from "@flowy/design-system";
import type { Transcript } from "../assistant-api/transcript";
import { Markdown } from "@flowy/design-system/markdown";
import { ConciergeTranscript } from "./ConciergeTranscript";

export function MessageList({chat}:{chat:Transcript}) {
  const {t}=useTranslation();
  const {messages,previews,next,loading,unavailable}=useSyncExternalStore(chat.subscribe,()=>chat.view);
  const scroller=useRef<HTMLDivElement>(null);
  const app=useContext(FileContext);
  const visited=useRef(new Set<string>());
  const [missing,setMissing]=useState(false);
  const follow=useRef(true);
  useLayoutEffect(()=>{
    if (!app?.anchor || chat.taskId!==null || loading) return;
    const target=Array.from(scroller.current?.querySelectorAll<HTMLElement>("[data-chat-card-message]")??[])
      .find(element=>element.dataset.chatCardMessage===app.anchor);
    if(target) {
      follow.current=false;
      target.tabIndex=-1;
      target.focus({preventScroll:true});
      target.scrollIntoView({block:"center"});
      app.anchor=undefined;
    } else if (!unavailable && next && !visited.current.has(next) && visited.current.size<20) {
      visited.current.add(next);
      void chat.refresh(true);
    } else if (messages.length || unavailable || !next) {
      setMissing(true);
      app.anchor=undefined;
    }
  },[app,messages,next,loading,unavailable,chat]);
  useLayoutEffect(()=>{
    const node=scroller.current;
    if (node && follow.current) node.scrollTop=node.scrollHeight;
  },[messages,previews]);
  return <div ref={scroller} className="message-list" role="log" onScroll={event=>{
    const node=event.currentTarget;
    follow.current=node.scrollHeight-node.scrollTop-node.clientHeight<48;
  }}>
    {missing && <p role="status">{t("missingSource")}</p>}
    {next && <Button variant="ghost" disabled={loading} onClick={()=>void chat.refresh(true)}>{t("older")}</Button>}
    {unavailable && <ProviderOutageNotice retry={()=>void chat.refresh()}/>}
    <ConciergeTranscript messages={messages}/>
    {previews.map(item=><Markdown key={item.messageId} controls={false}>{item.text}</Markdown>)}
  </div>;
}
