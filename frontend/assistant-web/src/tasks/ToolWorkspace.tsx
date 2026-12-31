import { useLayoutEffect, useRef, useState } from "react";
import {
  Button, ChevronLeft, DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger,
  ListChecks, Tabs, TabsList, TabsTrigger, TabsContent, X, cn,
} from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import type { SessionController } from "../assistant-api/session";
import type { Task } from "../assistant-api/task";
import { Chat } from "../chat/Chat";
import { TaskGlyph } from "./TaskGlyph";
import { HorizontalScrollRail } from "./HorizontalScrollRail";
import { fitTabs } from "./tool-tab-fit";
import { closeTaskTab, syncOpenTaskTabs } from "./tool-tasks";

interface ToolWorkspaceProps {
  app:SessionController;
  task:Task;
  tasks:Task[];
  close:()=>void;
}

export function ToolWorkspace({app,task,tasks,close}:ToolWorkspaceProps) {
  const {t}=useTranslation();
  const [ids,setIds]=useState<string[]>([]);
  const strip=useRef<HTMLDivElement>(null);
  const [width,setWidth]=useState<number|null>(null);
  const openIds=syncOpenTaskTabs(ids,task.taskId,tasks);
  useLayoutEffect(()=>{
    setIds(previous=>syncOpenTaskTabs(previous,task.taskId,tasks));
  },[task.taskId,tasks]);
  useLayoutEffect(()=>{
    const row=strip.current!;
    const observer=new ResizeObserver(()=>setWidth(row.clientWidth));
    observer.observe(row);
    return ()=>observer.disconnect();
  },[]);

  function remove(id:string) {
    const {openIds:remaining,nextSelected}=closeTaskTab(openIds,id,task.taskId);
    setIds(remaining);
    if (nextSelected===null) close();
    else if (nextSelected!==task.taskId) app.selectTask(nextSelected);
  }

  return <aside aria-label={task.title} className="task-workspace relative overflow-hidden">
    <Button variant="ghost" size="icon" aria-label={t("backChat")} title={t("backChat")}
      className="absolute left-1 top-1 z-10" onClick={close}><ChevronLeft/></Button>
    <Tabs value={task.taskId} onValueChange={id=>app.selectTask(id)} className="h-full min-h-0 min-w-0 gap-0">
      <div className="flex h-12 shrink-0 items-center gap-1 pr-1 pl-12">
        <div ref={strip} className="min-w-0 flex-1 overflow-hidden">
          <HorizontalScrollRail id="task-tabs">
          <TabsList aria-label={t("tasks")} className="w-full justify-start p-0">
            {fitTabs(openIds,task.taskId,width).map(id=>{
              const item=tasks.find(entry=>entry.taskId===id)!;
              const active=id===task.taskId;
              return <div key={id} data-tool-tab={id}
                className={cn("group/tab relative flex h-9 min-w-0 shrink items-center rounded-12 pr-1 transition-colors", active && "bg-surface-muted")}>
                <TabsTrigger value={id} title={item.title} className="h-full min-w-0 max-w-48 gap-1 pr-0 pl-2 after:hidden"
                  onKeyDown={event=>{if (event.key==="Delete") {event.preventDefault(); remove(id);}}}>
                  <TaskGlyph state={item.state} className="size-3.5"/>
                  <span data-tool-tab-label className="truncate">{item.title}</span>
                </TabsTrigger>
                <button type="button" data-tool-tab-close onClick={()=>remove(id)}
                  aria-label={t("shell.close")+" "+item.title}
                  className={cn("flex size-6 shrink-0 items-center justify-center text-subtle-foreground",
                    !active && "touch-show opacity-0 focus-visible:opacity-100 group-focus-within/tab:opacity-100 group-hover/tab:opacity-100")}>
                  <X className="size-3.5" aria-hidden/>
                </button>
              </div>;
            })}
          </TabsList>
          </HorizontalScrollRail>
        </div>
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button variant="ghost" size="icon" data-tool-all-tabs aria-label={t("tasks")}><ListChecks/></Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="max-h-80 max-w-72 overflow-auto">
            {tasks.map(item=><DropdownMenuItem key={item.taskId} onSelect={()=>app.selectTask(item.taskId)}>
              <TaskGlyph state={item.state}/><span className="truncate">{item.title}</span>
            </DropdownMenuItem>)}
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
      {openIds.map(id => (
        <TabsContent key={id} value={id} forceMount hidden={id !== task.taskId}
          inert={id !== task.taskId} className="min-h-0 data-[state=inactive]:hidden">
          <Chat app={app} taskId={id}/>
        </TabsContent>
      ))}
    </Tabs>
  </aside>;
}
