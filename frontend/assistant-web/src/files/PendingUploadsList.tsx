import { Button } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import type { FileStore } from "../assistant-api/files";

export function PendingUploadsList({files,target,busy}:{files:FileStore;target:string|null;busy:boolean}) {
  const {t}=useTranslation();
  return <div className="pending-files">
    {files.view.selectionError?.target===target && <p role="alert">{t("files.UNAVAILABLE")}</p>}
    {files.pending(target).map(file=><div key={file.uploadId}>
      <span>{file.name} · {t("files."+file.state)} · {t("files.parse."+file.parseState)}</span>
      <Button variant="ghost" disabled={busy||file.cancelling} onClick={()=>void files.check(file.uploadId)}>{t("files.check")}</Button>
      <Button variant="ghost" disabled={busy||file.cancelling} onClick={()=>void files.cancel(file.uploadId)}>{t("files.cancel")}</Button>
    </div>)}
  </div>;
}
