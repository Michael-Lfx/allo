import { useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import {
  Button, IconButton, Input, Package, Popover, PopoverContent, PopoverTrigger,
  Sheet, SheetDescription, SheetTitle, X,
} from "@flowy/design-system";
import type { SessionController } from "../../assistant-api/session";
import type { Asset } from "../../assistant-api/decode";
import type { Transcript } from "../../assistant-api/transcript";
import { FileChip } from "../FileChip";

function identity(asset: Asset) {
  return JSON.stringify([asset.taskId, asset.parentId, asset.assetId, asset.revision]);
}

export function QuickOutputList({app, chat, chip}: {app: SessionController; chat: Transcript; chip: string}) {
  const {t} = useTranslation("files", {keyPrefix: "outputs"});
  const [open, setOpen] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const [query, setQuery] = useState("");
  const [type, setType] = useState("");
  const {messages} = useSyncExternalStore(chat.subscribe, () => chat.view);
  const files = app.files;
  if (!files) return null;
  const seen = new Map<string, Asset>();
  if (open || expanded) {
    for (const message of [...messages].reverse()) {
      for (const asset of message.assets) seen.set(identity(asset), asset);
    }
    for (const task of app.view.snapshot?.tasks ?? []) {
      if (task.latest) seen.set(identity(task.latest), task.latest);
    }
  }
  const rows = [...seen.values()];
  const filtered = expanded ? rows.filter(item => (!type || item.mediaType === type)
    && item.name.toLowerCase().includes(query.trim().toLowerCase())) : rows.slice(0, 4);
  function close() {
    setOpen(false);
    setExpanded(false);
    setQuery("");
    setType("");
  }
  const list = (
    <div className="space-y-2">
      {filtered.length === 0 && <p className="text-ui text-muted-foreground">{t("empty")}</p>}
      {filtered.map(item => (
        <div key={identity(item)} className="min-w-0">
          <FileChip files={files} item={item} onOpen={close} />
          {expanded && <p className="truncate text-aux text-muted-foreground">{item.mediaType}</p>}
        </div>
      ))}
    </div>
  );
  return <>
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <button type="button" data-quick-outputs className={chip} title={t("title")} aria-label={t("title")}>
          <Package aria-hidden /><span className="hidden @xl:inline">{t("title")}</span>
        </button>
      </PopoverTrigger>
      <PopoverContent side="top" align="end" collisionPadding={12} aria-label={t("title")}
        className="max-h-[var(--radix-popover-content-available-height)] w-88 max-w-[calc(100vw-1.5rem)] space-y-3 overflow-auto p-4">
        <p data-outputs-unavailable className="text-aux text-muted-foreground">{t("partial")}</p>
        {list}
        <Button data-all-outputs variant="ghost" onClick={() => {setOpen(false); setExpanded(true);}}>
          {t("all")}
        </Button>
      </PopoverContent>
    </Popover>
    {expanded && <Sheet open onClose={close} widthClassName="w-full max-w-lg">
      <div data-outputs-pane className="space-y-4 overflow-auto p-5">
        <div className="flex items-center justify-between">
          <SheetTitle>{t("all")}</SheetTitle>
          <IconButton icon={<X />} label={t("close")} onClick={close} />
        </div>
        <SheetDescription>{t("partial")}</SheetDescription>
        <Input type="search" aria-label={t("search")} placeholder={t("search")} value={query}
          onChange={e => setQuery(e.target.value)} />
        <select className="w-full rounded-8 border border-border bg-background p-2 text-ui"
          aria-label={t("types")} value={type} onChange={e => setType(e.target.value)}>
          <option value="">{t("types")}</option>
          {[...new Set(rows.map(item => item.mediaType))].map(mime => <option key={mime}>{mime}</option>)}
        </select>
        {list}
        <div className="border-t border-border pt-3">
          <Button disabled variant="ghost">{t("export")}</Button>
          <Button disabled variant="ghost">{t("open")}</Button>
          <p className="text-aux text-muted-foreground">{t("unavailable")}</p>
        </div>
      </div>
    </Sheet>}
  </>;
}
