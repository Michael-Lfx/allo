import { File, FileCode, FileSpreadsheet, FileImage, FileText, FileArchive, FileJson, FileVideo, FileAudio } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import type { Asset } from "../assistant-api/decode";
import type { FileStore } from "../assistant-api/files";

function iconFor(name: string) {
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  if (/^(xls|xlsx|csv|tsv)$/.test(ext)) return FileSpreadsheet;
  if (/^(md|txt|pdf|doc|docx|markdown)$/.test(ext)) return FileText;
  if (/^(png|jpg|jpeg|svg|webp|gif)$/.test(ext)) return FileImage;
  if (/^(zip|rar|gz|7z|tar)$/.test(ext)) return FileArchive;
  if (/^(mp4|mov|webm)$/.test(ext)) return FileVideo;
  if (/^(mp3|wav|m4a|flac)$/.test(ext)) return FileAudio;
  if (ext === "json") return FileJson;
  if (/^(html|css|js|jsx|ts|tsx|py|rs|xml|sql)$/.test(ext)) return FileCode;
  return File;
}

export function FileChip({files,item,label,onOpen}:{onOpen?:()=>void;files:FileStore;item:Asset|{messageId:string;uploadId:string};label?:string}) {
  const {t}=useTranslation();
  const FileIcon = iconFor("assetId" in item ? item.name : label ?? "");
  const display = "assetId" in item
    ? (label ?? "") + item.name + " · v" + item.revision
    : label ?? t("files.original");
  return (
    <button type="button" onClick={()=>{onOpen?.(); void files.open(item);}} title={display}
      className="file-chip inline-flex max-w-full items-center gap-2 rounded-8 border border-border bg-muted px-2 py-1 align-middle text-ui text-foreground !no-underline outline-1 outline-offset-0 outline-transparent hover:border-border-strong focus-visible:outline-solid focus-visible:outline-ring/50">
      <FileIcon className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
      <span className="min-w-0 truncate">{display}</span>
    </button>
  );
}
