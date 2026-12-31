import { File as FileIcon } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import type { Asset } from "../assistant-api/decode";
import type { FileStore } from "../assistant-api/files";

export function FileChip({files,item,label}:{files:FileStore;item:Asset|{messageId:string;uploadId:string};label?:string}) {
  const {t}=useTranslation();
  const display = "assetId" in item
    ? (label ?? "") + item.name + " · v" + item.revision
    : label ?? t("files.original");
  return (
    <button type="button" onClick={()=>void files.open(item)} title={display}
      className="file-chip inline-flex max-w-full items-center gap-2 rounded-8 border border-border bg-muted px-2 py-1 align-middle text-ui text-foreground !no-underline outline-1 outline-offset-0 outline-transparent hover:border-border-strong focus-visible:outline-solid focus-visible:outline-ring/50">
      <FileIcon className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
      <span className="min-w-0 truncate">{display}</span>
    </button>
  );
}
