import { Button } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import type { Asset } from "../assistant-api/decode";
import type { FileStore } from "../assistant-api/files";

export function FileChip({files,item,label}:{files:FileStore;item:Asset|{messageId:string;uploadId:string};label?:string}) {
  const {t}=useTranslation();
  return <Button variant="outline" className="file-chip" onClick={()=>void files.open(item)}>
    {label} {"assetId" in item?item.name+" · v"+item.revision:label?"":t("files.original")}
  </Button>;
}
