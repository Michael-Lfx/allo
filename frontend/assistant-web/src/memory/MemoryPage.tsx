import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router-dom";
import {
  BrainCircuit, Button, FolderOpen, IconButton, Input, Popover, PopoverContent,
  PopoverTrigger, Sheet, SheetDescription, SheetTitle, X,
} from "@flowy/design-system";
import { useBackendStubs, type MemoryItem, type WorkingFolderItem, type StubResult } from "../backend-stubs";
import { PageShell, PageBody, PageHeader } from "../shell/PageShell";

function useRows<T>(read: () => Promise<StubResult<readonly T[]>>) {
  const [result, setResult] = useState<{read: typeof read; rows: readonly T[] | null}>();
  useEffect(() => {
    let active = true;
    void read().then(response => {
      if (active) setResult({read, rows: response.ok ? response.data : null});
    }).catch(() => { if (active) setResult({read, rows: null}); });
    return () => { active = false; };
  }, [read]);
  return result?.read === read ? result.rows : undefined;
}

function MemoryFileSheet({item, close}: {item: MemoryItem | null; close: () => void}) {
  const {t} = useTranslation("files", {keyPrefix: "memory"});
  return (
    <Sheet open onClose={close} widthClassName="w-full max-w-lg">
      <div className="flex items-center justify-between gap-2 border-b border-border p-4">
        <SheetTitle className="truncate">{item?.title ?? t("new")}</SheetTitle>
        <IconButton icon={<X />} label={t("close")} onClick={close} />
      </div>
      <div className="grid gap-4 overflow-y-auto p-5 text-ui">
        <SheetDescription>{t("draft")}</SheetDescription>
        {item && <p className="wrap-anywhere text-aux">{item.path} · {item.updatedAt}</p>}
        <label>{t("name")}<Input defaultValue={item?.title} /></label>
        <label>{t("content")}
          <textarea className="mt-2 w-full rounded-8 border border-border bg-background p-3" rows={14}
            defaultValue={item?.content} />
        </label>
        <div className="flex justify-end gap-2">
          {item && <Button disabled variant="ghost">{t("delete")}</Button>}
          <Button disabled>{t("save")}</Button>
        </div>
      </div>
    </Sheet>
  );
}

function folder(item: MemoryItem) {
  return item.path.split(/[/\\]/).slice(0, -1).join("/");
}

function Memories({compact = false}: {compact?: boolean}) {
  const {t} = useTranslation("files", {keyPrefix: "memory"});
  const rows = useRows(useBackendStubs().listMemories);
  const [editing, setEditing] = useState<string | null>();
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState<string>();
  const current = rows?.find(row => row.memoryId === editing);
  const filtered = rows?.filter(row => (category === undefined || folder(row) === category)
    && [row.title, row.content, row.path].some(v => v.toLowerCase().includes(query.trim().toLowerCase())));
  return (
    <section className="space-y-3 text-ui">
      <div className="flex items-center justify-between">
        <h2 className="flex items-center gap-2 font-medium"><BrainCircuit className="size-4" />{t("title")}</h2>
        {!compact && <Button variant="outline" onClick={() => setEditing(null)}>{t("new")}</Button>}
      </div>
      {rows && rows.length > 0 && <>
        <Input type="search" aria-label={t("search")} placeholder={t("search")} value={query}
          onChange={e => setQuery(e.target.value)} />
        <div className="flex flex-wrap gap-1">
          {[undefined, ...new Set(rows.map(folder))].map(value => (
            <Button key={JSON.stringify([value])} variant={value === category ? "secondary" : "ghost"}
              className="max-w-full" aria-pressed={value === category} onClick={() => setCategory(value)}>
              <span className="truncate">{value === undefined ? t("all") : value || t("root")}</span>
            </Button>
          ))}
        </div>
      </>}
      {!filtered?.length && <p role="status" data-memory-unavailable={rows === null || undefined}
        className="text-muted-foreground">{t(rows === null ? "unavailable" : rows ? "empty" : "loading")}</p>}
      {filtered?.map(row => (
        <button key={row.memoryId} type="button" onClick={() => setEditing(row.memoryId)}
          className="block w-full rounded-8 p-2 text-left hover:bg-surface-hover">
          <strong className="block truncate">{row.title}</strong>
          <span className="line-clamp-2 wrap-anywhere text-muted-foreground">{row.content}</span>
        </button>
      ))}
      {(editing === null || current) && <MemoryFileSheet item={current ?? null} close={() => setEditing(undefined)} />}
    </section>
  );
}

function Folders() {
  const {t} = useTranslation("files", {keyPrefix: "memory"});
  const rows = useRows<WorkingFolderItem>(useBackendStubs().listWorkingFolders);
  return (
    <section className="space-y-3 text-ui">
      <h2 className="flex items-center gap-2 font-medium"><FolderOpen className="size-4" />{t("folders")}</h2>
      {!rows?.length && <p role="status" data-folders-unavailable={rows === null || undefined}
        className="text-muted-foreground">{t(rows === null ? "folderUnavailable" : rows ? "noFolders" : "loading")}</p>}
      {rows?.map(row => (
        <div key={row.folderId} className="flex items-center gap-2">
          <span className="min-w-0 flex-1 truncate">{row.label}</span>
          <span className="text-aux">{t(row.mode)}</span>
          <Button disabled variant="ghost">{t("remove")}</Button>
        </div>
      ))}
      <Button disabled variant="outline">{t("add")}</Button>
    </section>
  );
}

export function MemoryLayer({kind, chip}: {kind: "memory" | "folders"; chip: string}) {
  const {t} = useTranslation("files", {keyPrefix: "memory"});
  const memory = kind === "memory";
  const label = t(memory ? "title" : "folders");
  const Icon = memory ? BrainCircuit : FolderOpen;
  return (
    <Popover>
      <PopoverTrigger asChild>
        <button type="button" className={chip} aria-label={label} title={label}
          data-quick-memory={memory || undefined} data-quick-folders={!memory || undefined}>
          <Icon aria-hidden /><span className="hidden @xl:inline">{label}</span>
        </button>
      </PopoverTrigger>
      <PopoverContent side="top" collisionPadding={12} aria-label={label}
        className="max-h-[var(--radix-popover-content-available-height)] w-88 max-w-[calc(100vw-1.5rem)] overflow-auto p-4">
        {memory ? <Memories compact /> : <Folders />}
        <Link to="/memory" className="mt-3 block border-t border-border pt-3 text-ui">{t("manage")}</Link>
      </PopoverContent>
    </Popover>
  );
}

export function MemoryPage() {
  const {t} = useTranslation("files");
  return (
    <PageShell><PageBody>
      <PageHeader title={t("memory.manage")} />
      <div className="space-y-5">
        <div className="rounded-16 border border-border bg-surface p-5"><Memories /></div>
        <div className="rounded-16 border border-border bg-surface p-5"><Folders /></div>
      </div>
    </PageBody></PageShell>
  );
}
