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
  const [paused,setPaused]=useState(false);
  const follow=useRef(true);
  useLayoutEffect(()=>{
    if (!app?.anchor || chat.taskId!==app.anchor.taskId || loading || paused) return;
    const {messageId,uploadId}=app.anchor;
    const exact=messages.some(m=>m.messageId===messageId &&
      (!uploadId || (m.origin==="user" && m.uploadIds.includes(uploadId))));
    const target=Array.from(scroller.current?.querySelectorAll<HTMLElement>("[data-chat-card-message]")??[])
      .find(element=>exact && element.dataset.chatCardMessage===messageId);
    if(target) {
      follow.current=false;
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
  useLayoutEffect(()=>{
    const node=scroller.current;
    if (node && follow.current) node.scrollTop=node.scrollHeight;
  },[messages,previews]);
  return <div ref={scroller} className="message-list" role="log" onScroll={event=>{
    const node=event.currentTarget;
    follow.current=node.scrollHeight-node.scrollTop-node.clientHeight<48;
  }}>
    {missing && <p role="status">{t("missingSource")}</p>}
    {paused && <Button onClick={()=>{visited.current.clear();setPaused(false);}}>{t("continueSource")}</Button>}
    {next && !paused && <Button variant="ghost" disabled={loading} onClick={()=>void chat.refresh(true)}>{t("older")}</Button>}
    {unavailable && <ProviderOutageNotice retry={()=>void chat.refresh()}/>}
    <ConciergeTranscript messages={messages}/>
    {previews.map(item=><Markdown key={item.messageId} controls={false}>{item.text}</Markdown>)}
  </div>;
}
