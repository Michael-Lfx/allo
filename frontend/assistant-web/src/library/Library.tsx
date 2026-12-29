import {useEffect,useState,useSyncExternalStore} from "react";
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
  useEffect(()=>{void files.search(files.view.query);},[files]);
  return <article className="library">
    <h1>{t("library")}</h1>
    <form onSubmit={e=>{e.preventDefault();void files.search(query.trim());}}>
      <input type="search" aria-label={t("byName")} placeholder={t("byName")}
        value={query} onChange={e=>set(e.target.value)}/>
      <Button type="submit">{t("searchFiles")}</Button>
    </form>
    {view.items.map(({messageId,ref})=>{
      const output="assetId" in ref;
      const task=output?app.view.snapshot?.tasks.find(task=>task.taskId===ref.taskId):undefined;
      const key=output?[messageId,ref.parentId,ref.assetId]:[messageId,ref.uploadId];
      return <section key={JSON.stringify(key)}>
        {output?<FileChip files={files} item={ref}/>:<FileChip files={files} item={{messageId,uploadId:ref.uploadId}} label={ref.name}/>}
        <small>{output?[task?.title,ref.taskId].filter(Boolean).join(" · "):t("files.original")}</small>
        <Button variant="ghost" onClick={()=>{
          app.selectTask();
          app.anchor=task?.sourceId??messageId;
          navigate("/");
        }}>{t(task?"sourceTask":"sourceMessage")}</Button>
      </section>;
    })}
    {view.searching?<p role="status">{t("files.loading")}</p>:view.searchFailed?
      <Button variant="outline" onClick={()=>void files.search(view.query)}>{t("retryRead")}</Button>:
      view.cursor?<Button variant="outline" onClick={()=>void files.search(view.query,true)}>{t("moreFiles")}</Button>:
      !view.items.length && <p>{t("noFiles")}</p>}
  </article>;
}
