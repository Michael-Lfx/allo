import {createContext,useContext} from "react";
import {useTranslation} from "react-i18next";
import type {SessionController} from "../assistant-api/session";
import type {Message} from "../assistant-api/decode";
import { TaskLink } from "../tasks/TaskLink";
import {visibleAssets} from "./outputs/project-outputs";
import { FileChip } from "./FileChip";

import type { Reading } from "../assistant-api/files";
import type { Asset } from "../assistant-api/decode";

// Sheets consume a single exact preview, never the desktop port or shared reader state.
export type PreviewAsset = (asset:Asset)=>Promise<Reading | undefined>;
export const AssetPreview = createContext<PreviewAsset | undefined>(undefined);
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
    {!(message.taskId && message.origin==="report") && visibleAssets(message).map(asset=>
      <FileChip files={files} key={JSON.stringify([asset.parentId,asset.assetId])} item={asset}/>)}
    {latest?.map(task=><TaskLink key={"open:"+task.taskId} task={task} label={t("openTask")}
      onOpen={()=>app?.selectTask(task.taskId)}/>)}
    {latest?.map(task=>task.latest?.taskId===task.taskId && <FileChip key={task.taskId} files={files}
      item={task.latest} label={task.title+" · "+t("files.latest")+" "}/>)}
  </div>;
}
