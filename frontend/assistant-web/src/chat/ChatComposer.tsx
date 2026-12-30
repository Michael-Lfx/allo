import { ChatEdgeBlur } from "./ChatEdgeBlur";
import { useEffect, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";
import type { InputQueue } from "../assistant-api/inputs";
import type { Transcript } from "../assistant-api/transcript";
import { ConciergeQuickBar } from "./ConciergeQuickBar";
import { ConciergeComposer } from "./ConciergeComposer";
import { ErrorEventView } from "./ErrorEventView";
import { PendingUploadsList } from "../files/PendingUploadsList";
import { DropOverlay } from "../files/DropOverlay";
import { useFileDropArea } from "../files/use-file-drop-area";
import { actions, bindTask } from "../assistant-api/task";

export function ChatComposer({app,chat,queue}:{app:SessionController;chat:Transcript;queue:InputQueue}) {
  const {t}=useTranslation();
  const {taskId}=chat;
  const attempt=useSyncExternalStore(queue.subscribe,()=>queue.get(taskId));
  const [text,setText]=useState(()=>app.drafts.get(taskId) ?? "");
  const task=app.view.snapshot?.tasks.find(row=>row.taskId===taskId);
  const busy=attempt?.status==="pending" || attempt?.status==="unknown";
  const files=app.files!;
  useSyncExternalStore(files.subscribe,()=>files.view);
  useEffect(()=>{
    if (taskId!==null) void app.loadFeatures(taskId);
    return ()=>{if(files.dropTarget===taskId) files.dropTarget=undefined;};
  },[app,files,taskId]);
  const upload=app.features(taskId)?.upload.state==="available";
  const uploadIds=files.pending(taskId).map(file=>file.uploadId);
  const ready=files.ready(taskId,uploadIds) && (!uploadIds.length || upload);
  const drop=useFileDropArea(files,taskId,!busy && upload);
  function edit(value:string) {
    app.drafts.set(taskId,value);
    setText(value);
  }
  useEffect(()=>{
    if (attempt?.status!=="accepted") return;
    if (attempt.intent.kind==="message") setText(app.drafts.get(taskId)??"");
    void chat.refresh();
  },[attempt,app,taskId,chat,files]);
  const hidden=taskId!==null && (!task || !actions(task).includes("message") || queue.answered(bindTask(task,"message")));
  const disabled=hidden || app.features(taskId)?.text.state!=="available";
  const tray=<>
    {!upload && uploadIds.length>0 && files.view.selectionError?.target!==taskId &&
      <p role="alert" className="mb-1 px-1 text-ui text-destructive">{t("files.UNAVAILABLE")}</p>}
    <PendingUploadsList files={files} target={taskId} busy={busy}/>
  </>;
  const padding=taskId===null ? "pb-[calc(var(--rome-safe-area-bottom)+0.5rem)]"
    : "pb-[calc(var(--rome-safe-area-bottom)+1rem)] md:pb-[calc(var(--rome-safe-area-bottom)+1.5rem)]";
  return <div data-chat-floor className={"pointer-events-none sticky bottom-0 z-10 shrink-0 px-3 md:px-6 max-md:pointer-events-auto max-md:bg-chat-canvas "+padding}>
    <ChatEdgeBlur edge="bottom" />
    <div className="compose-area group/composer pointer-events-auto relative mx-auto max-w-5xl" {...drop.handlers}>
      {drop.over && <DropOverlay/>}
      {hidden && tray}
      {attempt && <div role="status" className="mb-2 text-center text-ui text-muted-foreground">
        {t("submission." + attempt.status)}
        {attempt.error && <ErrorEventView code={attempt.error}/>}
        {attempt.receipt?.links.map(link=>{
          const current=app.view.snapshot?.tasks.find(row=>row.taskId===link.taskId);
          return <span key={link.taskId}> · {current?.title??link.taskId} v{link.revision}
            {BigInt(current?.received??link.received)<BigInt(link.revision) && " · "+t("awaitReceipt")}
          </span>;
        })}
        {attempt.status==="unknown" && <Button variant="outline" onClick={()=>void queue.lookup(taskId)}>
          {t("lookup")}
        </Button>}
      </div>}
      {!hidden && <ConciergeComposer text={text} busy={busy} disabled={disabled || !ready}
        task={taskId!==null} attached={uploadIds.length>0} pick={upload ? source=>void files.pick(taskId,source):undefined} edit={edit} send={()=>{
        if (busy || disabled || !ready || (!text.trim() && !uploadIds.length)) return;
        void queue.submit(task ? {...bindTask(task,"message",text),uploadIds} :
          {kind:"message",text,taskId:null,expectedRevision:null,uploadIds,waitId:null});
      }}>{tray}</ConciergeComposer>}
      {taskId===null && <ConciergeQuickBar app={app}/>}
    </div>
  </div>;
}
