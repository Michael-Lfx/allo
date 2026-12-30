import {useEffect,useRef,useState,useSyncExternalStore} from "react";
import {useNavigate} from "react-router-dom";
import {useTranslation} from "react-i18next";
import {Button,Input,Search,Spinner} from "@flowy/design-system";
import type {SessionController} from "../assistant-api/session";
import {FileRow} from "./FileRow";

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
  return <div className="library mx-auto flex h-full min-h-0 w-full min-w-0 max-w-5xl flex-col p-3 md:p-6">
    <h1 className="mb-3 shrink-0 text-section text-foreground">{t("library")}</h1>
    <form
      role="search"
      className="mb-3 flex shrink-0 items-center gap-2"
      onSubmit={event=>{
        event.preventDefault();
        cancel();
        void files.search(query.trim());
      }}
    >
      <div className="relative flex min-w-0 flex-1 items-center">
        <Search size={14} strokeWidth={1.8} aria-hidden="true"
          className="pointer-events-none absolute left-3 text-subtle-foreground"/>
        <Input type="search" aria-label={t("byName")} placeholder={t("byName")}
          className="min-w-0 flex-1 pl-8" value={query} onChange={event=>set(event.target.value)}
          onKeyDown={event=>{
            if (event.key==="Enter" && (event.nativeEvent.isComposing || event.keyCode===229)) {
              event.preventDefault();
            }
          }}/>
      </div>
      <Button type="submit">{t("searchFiles")}</Button>
    </form>
    {status && <div role="status">
      {status==="loading" && t("files.loading")}
      {status==="more" && <Button onClick={()=>void resume()}>{t("continueSource")}</Button>}
      {status==="missing" && t("missingSource")}
      {status==="error" && <Button onClick={()=>lookup.current && locate(lookup.current.messageId,lookup.current.uploadId)}>{t("retryRead")}</Button>}
    </div>}
    <div className="flex min-h-0 flex-1 flex-col overflow-auto" aria-busy={!!view.searching}>
      {view.items.map(({messageId,ref})=>{
        const output="assetId" in ref;
        const task=output?app.view.snapshot?.tasks.find(task=>task.taskId===ref.taskId):undefined;
        const key=output?[messageId,ref.parentId,ref.assetId]:[messageId,ref.uploadId];
        return <FileRow key={JSON.stringify(key)}
          name={ref.name}
          revision={output?ref.revision:undefined}
          unavailable={!output && ref.state==="failed"?t("linkedUnavailable"):undefined}
          onSelect={()=>void files.open(output?ref:{messageId,uploadId:ref.uploadId})}
          description={output?[task?.title,ref.taskId].filter(Boolean).join(" · "):t("files.original")}
          action={<Button variant="ghost" onClick={()=>{
            if (!output) return locate(messageId,ref.uploadId);
            cancel();
            show(null,task?.sourceId??messageId);
          }}>{t(task?"sourceTask":"sourceMessage")}</Button>}
        />;
      })}
      {view.searching ? (
        <div className="flex items-center justify-center gap-2 py-8 text-ui text-subtle-foreground">
          <Spinner size="sm" label={t("libraryLoading")}/>
          <span aria-hidden>{t("libraryLoading")}</span>
        </div>
      ) : view.searchFailed ? (
        <Button variant="outline" onClick={()=>void files.search(view.query,!!view.cursor)}>{t("retryRead")}</Button>
      ) : view.cursor ? (
        <Button variant="outline" onClick={()=>void files.search(view.query,true)}>{t("moreFiles")}</Button>
      ) : !view.items.length && (
        <div role="status" className="mt-2 rounded-8 border border-dashed border-border p-6 text-center text-ui text-muted-foreground">
          {t(view.query?"noFiles":"libraryEmpty")}
        </div>
      )}
    </div>
  </div>;
}
