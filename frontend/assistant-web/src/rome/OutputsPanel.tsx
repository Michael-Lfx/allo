import {createContext,useContext} from "react";
import {useTranslation} from "react-i18next";
import type {SessionController} from "../assistant-api/session";
import type {Message} from "../assistant-api/decode";
import { Button } from "@flowy/design-system";
import { FileChip } from "./FileChip";

export const FileContext=createContext<SessionController|undefined>(undefined);
export function OutputsPanel({message}:{message:Message}) {
  const app=useContext(FileContext);
  const files=app?.files;
  const {t}=useTranslation();
  if (!files) return null;
  // Rust reuses the original message ID in a task's forward projection.
  const latest=message.taskId===null && message.origin==="user"
    ? app?.view.snapshot?.tasks.filter(task=>task.sourceId===message.messageId) : undefined;
  return <div className="output-files">
    {message.uploadIds.map((uploadId,i)=><FileChip key={uploadId} files={files}
      item={{messageId:message.messageId,uploadId}} label={t("files.original")+" "+(i+1)}/>)}
    {!(message.taskId && message.origin==="report") && message.assets.map(asset=>
      <FileChip files={files} key={JSON.stringify([asset.parentId,asset.assetId])} item={asset}/>)}
    {latest?.map(task=><Button key={"open:"+task.taskId} variant="outline" className="open-source-task"
      onClick={()=>app?.selectTask(task.taskId)}>{t("openTask")} · {task.title}</Button>)}
    {latest?.map(task=>task.latest && <FileChip key={task.taskId} files={files}
      item={task.latest} label={task.title+" · "+t("files.latest")+" "}/>)}
  </div>;
}
