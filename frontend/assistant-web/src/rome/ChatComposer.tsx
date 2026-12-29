import { useEffect, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";
import type { InputQueue } from "../assistant-api/inputs";
import type { Transcript } from "../assistant-api/transcript";
import { ConciergeComposer } from "./ConciergeComposer";
import { actions, bindTask } from "../assistant-api/task";

export function ChatComposer({app,chat,queue}:{app:SessionController;chat:Transcript;queue:InputQueue}) {
  const {t}=useTranslation();
  const {taskId}=chat;
  const attempt=useSyncExternalStore(queue.subscribe,()=>queue.get(taskId));
  const [text,setText]=useState(()=>app.drafts.get(taskId) ?? "");
  const task=app.view.snapshot?.tasks.find(row=>row.taskId===taskId);
  const busy=attempt?.status==="pending" || attempt?.status==="unknown";
  function edit(value:string) {
    app.drafts.set(taskId,value);
    setText(value);
  }
  useEffect(()=>{
    if (attempt?.status!=="accepted") return;
    if (app.drafts.get(taskId)===attempt.intent.text) {
      app.drafts.delete(taskId);
      setText("");
    }
    void chat.refresh();
  },[attempt,app,taskId,chat]);
  const disabled=taskId!==null ? !task || !actions(task).includes("message") || queue.answered(bindTask(task,"message"))
    : app.view.capabilities?.features.text.state!=="available";
  return <div className="compose-area">
    {attempt && <div role="status">
      {t("submission." + attempt.status)}
      {attempt.error==="STALE_REVISION" && <span> · {t("staleRevision")}</span>}
      {attempt.error==="STALE_WAIT" && <span> · {t("staleWait")}</span>}
      {attempt.status==="unknown" && <Button variant="outline" onClick={()=>void queue.lookup(taskId)}>
        {t("lookup")}
      </Button>}
    </div>}
    {(!task || !disabled) && <ConciergeComposer text={text} busy={busy} disabled={disabled} edit={edit} send={()=>{
      if (busy || disabled || !text.trim()) return;
      void queue.submit(task ? bindTask(task,"message",text) :
        {kind:"message",text,taskId:null,expectedRevision:null,uploadIds:[],waitId:null});
    }}/>}
  </div>;
}
