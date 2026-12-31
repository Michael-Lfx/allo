import {HistoryEntries} from "../file-browser/HistoryPanel";
import {UnifiedDiffViewer} from "../sync/UnifiedDiffViewer";
import { AssetPreview, type PreviewAsset } from "../../files/OutputsPanel";
import { useContext, useRef } from "react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button, IconButton, Sheet, SheetDescription, SheetTitle, X } from "@flowy/design-system";
import type { Asset, LibraryItem, Upload } from "../../assistant-api/decode";
import type { FileStore } from "../../assistant-api/files";
import { useBackendStubs } from "../../backend-stubs";
import { FileChip } from "../../files/FileChip";

function SyncStatusPanel() {
  const {t} = useTranslation("files", {keyPrefix: "browser"});
  const backend = useBackendStubs();
  const [sync, setSync] = useState<{status:string; changedCount:number} | null>();
  useEffect(() => {
    let active = true;
    void backend.readSyncStatus().then(result => {
      if (active) setSync(result.ok ? result.data : null);
    }).catch(() => { if (active) setSync(null); });
    return () => { active = false; };
  }, [backend]);
  return (
    <div className="space-y-1 rounded-12 border border-border p-3">
      <h3 className="font-medium">{t("sync")}</h3>
      <p role="status" data-sync-unavailable={sync === null || undefined} className="text-muted-foreground">
        {sync ? t(sync.status) + " · " + t("changes") + " " + sync.changedCount : sync === null ? t("offline") : "…"}
      </p>
    </div>
  );
}

// One contiguous hunk. Keep comparison linear even when both files are unrelated.
function VersionComparison({pair,path}: {pair: [string,string];path:string}) {
  const {t} = useTranslation("files", {keyPrefix: "browser"});
  if (pair[0] === pair[1]) return <p>{t("identical")}</p>;
  if (pair[0].length + pair[1].length > 262144) return <p>{t("limit")}</p>;
  const [a,b] = pair.map(text => text.split("\n"));
  let start = 0, tail = 0;
  const common = Math.min(a.length,b.length);
  while (start < common && a[start] === b[start]) start++;
  while (start + tail < common && a[a.length-1-tail] === b[b.length-1-tail]) tail++;
  const removed = a.slice(start,a.length-tail);
  const added = b.slice(start,b.length-tail);
  const offset = (n:number) => (n ? start+1 : start) + "," + n;
  const patch=[
    "@@ -" + offset(removed.length) + " +" + offset(added.length) + " @@",
    ...removed.map(line => "-" + line),
    ...added.map(line => "+" + line),
  ].join("\n");
  return <div data-diff><UnifiedDiffViewer diff={{path,patch}}/></div>;
}

export async function compareRevisions(preview:PreviewAsset, a:Asset, b:Asset):Promise<[string,string]|undefined> {
  if (a.taskId!==b.taskId || a.name!==b.name || BigInt(a.revision)>=BigInt(b.revision))
    throw Error("ASSET_CHANGED");
  const [left,right]=await Promise.all([preview(a),preview(b)]);
  if (left && right) return [left.text,right.text];
}

function VersionControls({asset, items, files, close}: {
  asset: Asset; items: LibraryItem[]; files: FileStore; close: () => void;
}) {
  const {t} = useTranslation("files", {keyPrefix: "browser"});
  const [diff, setDiff] = useState<[string,string] | "comparing" | "failedCompare">();
  const versions = items.map(item => item.ref).filter((ref): ref is Asset =>
    "assetId" in ref && asset.taskId === ref.taskId && asset.name === ref.name)
    .sort((a,b) => Number(BigInt(a.revision) - BigInt(b.revision)));
  const [before, setBefore] = useState(0);
  const [after, setAfter] = useState(versions.length - 1);
  const preview=useContext(AssetPreview);
  const sequence=useRef(0);
  useEffect(()=>()=>{sequence.current++},[files,before,after]);
  async function compare() {
    const id=++sequence.current;
    setDiff("comparing");
    try {
      const result=preview && await compareRevisions(preview,versions[before],versions[after]);
      if (id===sequence.current) setDiff(result ?? "failedCompare");
    } catch { if (id===sequence.current) setDiff("failedCompare"); }
  }
  return (
    <div data-file-history className="space-y-3">
      <p className="text-aux text-muted-foreground">{t("scope")}</p>
      <HistoryEntries embedded history={versions.map(ref=>({
        id:JSON.stringify([ref.parentId,ref.assetId,ref.revision,ref.sha256]),
        hash:ref.sha256,
        message:<FileChip files={files} item={ref} onOpen={close}/>,
      }))}/>
      {versions.length > 1 && <div className="flex flex-wrap items-center gap-2">
        {[before,after].map((index,i) => (
          <select key={i} className="rounded-8 border border-border bg-background p-2"
            disabled={diff === "comparing"} value={index} aria-label={t("compare") + " " + (i+1)}
            onChange={e => {setDiff(undefined); (i ? setAfter : setBefore)(Number(e.target.value));}}>
            {versions.map((version,j) => <option key={j} value={j}>v{version.revision}</option>)}
          </select>
        ))}
        <Button data-compare disabled={diff === "comparing" ||
          BigInt(versions[before].revision) >= BigInt(versions[after].revision)}
          onClick={() => void compare()}>{t("compare")}</Button>
      </div>}
      {diff && (typeof diff === "string" ? <p role="status">{t(diff)}</p> : <VersionComparison path={asset.name} pair={diff} />)}
    </div>
  );
}

export function BrowserPanel({items, files, drafts, selected, close}: {
  items: LibraryItem[]; files: FileStore; drafts: Upload[]; selected?: LibraryItem; close: () => void;
}) {
  const {t} = useTranslation("files", {keyPrefix: "browser"});
  const groups = new Map<string | null, LibraryItem[]>();
  for (const item of items) {
    const key = "assetId" in item.ref ? item.ref.taskId : null;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key)!.push(item);
  }
  const ref = selected?.ref;
  return (
    <Sheet open onClose={close} widthClassName="w-full max-w-lg">
      <div className="space-y-4 overflow-auto p-5 text-ui">
        <div className="flex items-center justify-between gap-2">
          <SheetTitle className="truncate">{ref?.name ?? t("title")}</SheetTitle>
          <IconButton icon={<X />} label={t("close")} onClick={close} />
        </div>
        <SheetDescription>{t(ref ? "actions" : "grouped")}</SheetDescription>
        {ref ? <>
          <dl className="grid grid-cols-2 gap-2">
            <dt>{t("type")}</dt><dd className="wrap-anywhere">{"mediaType" in ref ? ref.mediaType : "—"}</dd>
            <dt>{t("size")}</dt><dd>—</dd>
            <dt>{t("modified")}</dt><dd>—</dd>
          </dl>
          {"assetId" in ref && <VersionControls asset={ref} items={items} files={files} close={close} />}
        </> : <>
          <div data-library-tree className="space-y-2">
            {[...groups].map(([task,rows]) => (
              <details key={JSON.stringify(task)} className="rounded-8 border border-border p-3">
                <summary className="cursor-pointer wrap-anywhere">{task ?? t("originals")} · {rows.length}</summary>
                {rows.map(({ref,messageId}) => (
                  <div key={JSON.stringify([messageId,"assetId" in ref ? ref.assetId : ref.uploadId])} className="mt-2">
                    {"assetId" in ref ? <FileChip files={files} item={ref} onOpen={close} /> :
                      ref.state === "failed" ? <span>{ref.name} · {t("failed")}</span> :
                      <FileChip files={files} item={{messageId,uploadId:ref.uploadId}} label={ref.name} onOpen={close} />}
                  </div>
                ))}
              </details>
            ))}
          </div>
          {drafts.length > 0 && <div>
            <h3>{t("uploads")}</h3>
            {drafts.map(row => <p className="truncate" key={row.uploadId}>{row.name} · {t(row.state)}</p>)}
          </div>}
          <SyncStatusPanel />
        </>}
        <div className="border-t border-border pt-2">
          {(ref ? ["rename","move"] : ["mkdir"]).map(action =>
            <Button key={action} disabled variant="ghost">{t(action)}</Button>)}
          <p className="text-aux text-muted-foreground">{t("unavailable")}</p>
        </div>
      </div>
    </Sheet>
  );
}
