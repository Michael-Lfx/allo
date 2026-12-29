import { useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { Button, Dialog, DialogTitle, DialogDescription } from "@flowy/design-system";
import type { FileStore } from "../assistant-api/files";
import { FilePreview } from "./FilePreview";

export function FileView({files}:{files:FileStore}) {
  const {t}=useTranslation();
  const {reading,readError,loading}=useSyncExternalStore(files.subscribe,()=>files.view,()=>files.view);
  if (!reading && !readError && !loading) return null;
  const title=reading?.name??t("files.preview");
  const close=()=>files.dismiss();
  return <Dialog open onClose={close} ariaLabel={title} className="preferences-dialog file-view">
    <DialogTitle>{title}</DialogTitle>
    <DialogDescription>{reading?.revision?"v"+reading.revision:t("files.preview")}</DialogDescription>
    {loading && <p role="status">{t("files.loading")}</p>}
    {readError && <p role="alert">{t("files."+readError)}</p>}
    {reading && <div className="file-body"><FilePreview file={reading}/></div>}
    <Button onClick={close}>{t("files.close")}</Button>
  </Dialog>;
}
