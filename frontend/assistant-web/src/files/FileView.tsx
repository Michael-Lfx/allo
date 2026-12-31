import { useLayoutEffect, useRef, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { Button, Dialog, DialogTitle, DialogDescription } from "@flowy/design-system";
import type { FileStore } from "../assistant-api/files";
import { FileDetail, FileDetailHeader } from "./file-detail";
import { FilePreview } from "./FilePreview";

export function FileView({files}:{files:FileStore}) {
  const {t}=useTranslation();
  const {reading,readError,loading}=useSyncExternalStore(files.subscribe,()=>files.view,()=>files.view);
  const open=Boolean(reading || readError || loading);
  // A shared dialog has no Radix trigger. Keep the exact version's button through loading.
  const trigger=useRef<HTMLElement|null>(null);
  useLayoutEffect(()=>{
    if (open) {
      trigger.current=document.activeElement instanceof HTMLElement?document.activeElement:null;
    } else {
      if (trigger.current?.isConnected) trigger.current.focus({preventScroll:true});
      trigger.current=null;
    }
  },[open]);
  if (!open) return null;
  const title=reading?.name??t("files.preview");
  const close=()=>files.dismiss();
  return <Dialog open onClose={close} ariaLabel={title} className="file-view">
    <FileDetail header={
      <FileDetailHeader
        title={<DialogTitle className="truncate text-ui font-normal">{title}</DialogTitle>}
        titleHint={title}
        subtitle={<DialogDescription className="truncate text-aux">{reading?.revision ? "v"+reading.revision : t("files.preview")}</DialogDescription>}
        controls={<Button variant="ghost" size="sm" onClick={close}>{t("files.close")}</Button>}
      />
    }>
      {loading && <p className="p-4 text-ui text-muted-foreground" role="status">{t("files.loading")}</p>}
      {readError && <p className="p-4 text-ui text-destructive-fg" role="alert">{t("files."+readError)}</p>}
      {reading && <div className="file-body"><FilePreview file={reading}/></div>}
    </FileDetail>
  </Dialog>;
}
