import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { SessionController } from "../assistant-api/session";
import { Chat } from "../chat/Chat";
import { useDesktop } from "../hooks/use-desktop";
import { usePaneResize } from "../hooks/use-pane-resize";
import { ToolWorkspace } from "../tasks/ToolWorkspace";
import { computePaneMetrics, DEFAULT_PANE_RATIO, isCompactWorkspace, resolveReturnFocus } from "../tasks/tool-tasks";

export function FreeGrid({app}:{app:SessionController}) {
  const {t}=useTranslation();
  const tasks=app.view.snapshot?.tasks ?? [];
  const task=tasks.find(item=>item.taskId===app.targetTask);
  const grid=useRef<HTMLDivElement>(null);
  const main=useRef<HTMLDivElement>(null);
  const trigger=useRef<HTMLButtonElement|null>(null);
  const [containerWidth,setWidth]=useState(0);
  const [ratio,setRatio]=useState(DEFAULT_PANE_RATIO);
  const compact=isCompactWorkspace({isDesktop:useDesktop(),containerWidth});
  const split=!!task && !compact;
  const {available,chatWidth,min,max}=computePaneMetrics(containerWidth,ratio);
  const {separatorProps,resizing}=usePaneResize({
    size:chatWidth,min,max,onResize:size=>setRatio(size/available),onReset:()=>setRatio(DEFAULT_PANE_RATIO),
  });

  useLayoutEffect(()=>{
    const root=grid.current!;
    const observer=new ResizeObserver(()=>setWidth(root.clientWidth));
    observer.observe(root);
    setWidth(root.clientWidth);
    return ()=>observer.disconnect();
  },[]);

  const previouslyOpen=useRef(false);
  const open=!!task;
  useLayoutEffect(()=>{
    const chat=main.current!;
    if (previouslyOpen.current && !open && !app.anchor) {
      resolveReturnFocus<HTMLButtonElement|HTMLTextAreaElement>(trigger.current,node=>chat.contains(node),[
        chat.querySelector<HTMLButtonElement>("[data-quick-tasks]"),
        chat.querySelector<HTMLTextAreaElement>("textarea"),
      ])?.focus({preventScroll:true});
      trigger.current=null;
    }
    previouslyOpen.current=open;
    // Library navigation owns focus until its message anchor has been revealed.
    if (!open || !compact || app.anchor) return;
    const frame=requestAnimationFrame(()=>{
      const pane=grid.current?.querySelector("aside.task-workspace");
      if (pane?.contains(document.activeElement)) return;
      pane?.querySelector<HTMLButtonElement>(":scope > button")?.focus({preventScroll:true});
    });
    return ()=>cancelAnimationFrame(frame);
  },[open,compact,app]);

  return <div ref={grid} data-fills-viewport className="free-grid relative" data-open={open}
    style={{gridTemplateColumns:split ? chatWidth+"px 1px minmax(0,1fr)" : "minmax(0,1fr)"}}>
    <div ref={main} className="chat-page [&_[data-chat-scroller]]:[overflow-anchor:none]" style={open && compact ? {display:"none"} : undefined}
      onFocusCapture={event=>{
        const node=event.target;
        if (node instanceof HTMLButtonElement && node.matches("[data-quick-tasks], .open-source-task")) trigger.current=node;
      }}>
      <Chat app={app}/>
    </div>
    {split && <div {...separatorProps} data-pane-resizer aria-label={t("paneResize")}
      className="relative z-10 cursor-col-resize touch-none bg-border before:absolute before:inset-y-0 before:-inset-x-1 hover:bg-ring focus-visible:bg-ring data-[resizing]:bg-ring"/>}
    {split && resizing && <div data-pane-drag-shield aria-hidden className="absolute inset-0 z-10 cursor-col-resize select-none"/>}
    {task && <ToolWorkspace task={task} tasks={tasks} app={app} close={()=>app.selectTask()}/>}
  </div>;
}
