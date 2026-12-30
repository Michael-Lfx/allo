import {useEffect,useRef,useState,useSyncExternalStore} from "react";
import {useNavigate} from "react-router-dom";
import {useTranslation} from "react-i18next";
import {Button} from "@flowy/design-system";
import type {SessionController} from "../assistant-api/session";
import {FileChip} from "../files/FileChip";

export function Library({app}:{app:SessionController}) {
  const files=app.files!;
  const {t}=useTranslation();
  const navigate=useNavigate();
  const view=useSyncExternalStore(files.subscribe,()=>files.view);
  const [query,set]=useState(view.query);
  const lookup=useRef<{abort:AbortController;search:ReturnType<SessionController["locateUpload"]>;
    messageId:string;uploadId:string} | undefined>(undefined);
  const [status,setStatus]=useState<"loading"|"more"|"missing"|"error">();
  function cancel() {
    lookup.current?.abort.abort();
    lookup.current=undefined;
    setStatus(undefined);
  }
  useEffect(()=>{
    void files.search(files.view.query);
    return ()=>{lookup.current?.abort.abort();lookup.current=undefined;};
  },[files]);
  function show(taskId:string|null,messageId:string,uploadId?:string) {
    if (files!==app.files) return;
    if (taskId!==null && !app.view.snapshot?.tasks.some(item=>item.taskId===taskId)) {
      setStatus("missing");
      return;
    }
    app.selectTask(taskId??undefined);
    app.anchor={taskId,messageId,uploadId};
    navigate("/");
  }
  function locate(messageId:string,uploadId:string) {
    cancel();
    const abort=new AbortController();
    lookup.current={abort,search:app.locateUpload(messageId,uploadId,abort.signal),messageId,uploadId};
    void resume();
  }
  async function resume() {
    const job=lookup.current;
    if (!job) return;
    setStatus("loading");
    try {
      const result=await job.search.next();
      if (job!==lookup.current || files!==app.files) return;
      if (!result.done) return setStatus("more");
      if (!result.value) return setStatus("missing");
      show(result.value.taskId,job.messageId,job.uploadId);
    } catch {
      if (job===lookup.current) setStatus("error");
    }
  }
  return <article className="library">
    <h1>{t("library")}</h1>
    <form onSubmit={e=>{e.preventDefault();cancel();void files.search(query.trim());}}>
      <input type="search" aria-label={t("byName")} placeholder={t("byName")}
        value={query} onChange={e=>set(e.target.value)}/>
      <Button type="submit">{t("searchFiles")}</Button>
    </form>
    {status && <div role="status">
      {status==="loading" && t("files.loading")}
      {status==="more" && <Button onClick={()=>void resume()}>{t("continueSource")}</Button>}
      {status==="missing" && t("missingSource")}
      {status==="error" && <Button onClick={()=>lookup.current && locate(lookup.current.messageId,lookup.current.uploadId)}>{t("retryRead")}</Button>}
    </div>}
    {view.items.map(({messageId,ref})=>{
      const output="assetId" in ref;
      const task=output?app.view.snapshot?.tasks.find(task=>task.taskId===ref.taskId):undefined;
      const key=output?[messageId,ref.parentId,ref.assetId]:[messageId,ref.uploadId];
      return <section key={JSON.stringify(key)}>
        {output?<FileChip files={files} item={ref}/>:ref.state==="failed"?
          <span className="file-chip">{ref.name} · {t("linkedUnavailable")}</span>:
          <FileChip files={files} item={{messageId,uploadId:ref.uploadId}} label={ref.name}/>}
        <small>{output?[task?.title,ref.taskId].filter(Boolean).join(" · "):t("files.original")}</small>
        <Button variant="ghost" onClick={()=>{
          if (!output) return locate(messageId,ref.uploadId);
          cancel();
          show(null,task?.sourceId??messageId);
        }}>{t(task?"sourceTask":"sourceMessage")}</Button>
      </section>;
    })}
    {view.searching?<p role="status">{t("files.loading")}</p>:view.searchFailed?
      <Button variant="outline" onClick={()=>void files.search(view.query)}>{t("retryRead")}</Button>:
      view.cursor?<Button variant="outline" onClick={()=>void files.search(view.query,true)}>{t("moreFiles")}</Button>:
      !view.items.length && <p>{t("noFiles")}</p>}
  </article>;
}
