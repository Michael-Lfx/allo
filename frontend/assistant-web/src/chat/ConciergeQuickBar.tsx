import type { Transcript } from "../assistant-api/transcript";
import { QuickOutputList } from "../files/outputs/QuickOutputList";
import { OutputSourceContext, projectOutputs } from "../files/outputs/chat-outputs";
import { useOutputsPane } from "../files/outputs/OutputsPane";
import { useEffect, useState, useSyncExternalStore } from "react";
import { Link, useSearchParams } from "react-router-dom";
import { BrainCircuit, FolderOpen, Button, Input, Package } from "@flowy/design-system";
import { FilesPane } from "../library/files-pane";
import { useBackendStubs, type MemoryItem, type StubResult } from "../backend-stubs";
import { MemoryFileSheet } from "../memory/MemoryFileSheet";
import { ChatMemoryLayer } from "./quick-bar/ChatMemoryLayer";
import { useWorkingFolders } from "./quick-bar/use-working-folders";
import { WorkingFoldersLayer } from "./quick-bar/WorkingFoldersLayer";
import { useTranslation } from "react-i18next";
import {
  Cpu,
  Folder,
  ListChecks,
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";
import { LayerFooter } from "../tasks/QuickListParts";
import { TaskList } from "../tasks/TaskList";

export type ConciergeQuickBarProps = {
  chat: Transcript;
  app: SessionController;
  onOpenTask?: (taskId: string) => void;
  taskTrigger?: React.Ref<HTMLButtonElement>;
  onOpenTasks?: () => void;
};

const chip =
  "touch-target inline-flex h-7 cursor-pointer items-center justify-center gap-1 rounded-8 px-2 text-aux text-muted-foreground outline-none outline-1 outline-transparent transition-colors select-none hover:bg-surface-hover hover:text-foreground focus-visible:outline-solid focus-visible:outline-ring/50 data-[state=open]:bg-surface-hover data-[state=open]:text-foreground [&_svg]:size-3.5 [&_svg]:shrink-0";

// The desktop contract exposes text availability, not a switchable model.
export function ConciergeQuickBar({ app, chat, onOpenTask, onOpenTasks, taskTrigger }: ConciergeQuickBarProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const text = app.features(null)?.text.state;
  const status = t(
    text === "available" ? "available" : text === "denied" ? "pa.feature.denied" : "pa.feature.checking",
  );
  const capability = t("text") + " · " + status;
  const tasksNeedYou =
    app.view.snapshot?.tasks.some((task) => task.state === "waiting") ?? false;

  const openTask = (taskId: string) => {
    setOpen(false);
    if (onOpenTask) onOpenTask(taskId);
    else app.selectTask(taskId);
  };

  return (
    <div
      role="toolbar"
      aria-label={t("compose")}
      data-concierge-quick-bar
      className="@container pointer-events-auto mt-1 max-md:[@media(hover:none)]:group-has-[textarea:focus]/composer:hidden"
    >
      <div className="flex min-w-0 items-center gap-1 px-1">
        <Popover>
          <PopoverTrigger asChild>
            <button type="button" data-model-picker title={capability}
              aria-label={t("chat:picker.model") + " · " + capability} className={chip + " min-w-0"}>
              <Cpu aria-hidden />
              <span className="truncate">
                <span className="sr-only @md:not-sr-only">{t("text")} · </span>
                {status}
              </span>
            </button>
          </PopoverTrigger>
          <PopoverContent side="top" align="start" className="w-64 p-2">
            <div data-model-options className="grid gap-1 text-ui">
              <p className="px-2 py-1 text-aux">{capability}</p>
              {["model", "reasoning"].map(key => (
                <button type="button" key={key} disabled
                  className="flex justify-between rounded-8 px-2 py-1 text-muted-foreground">
                  {t("chat:picker." + key)}<span>{t("chat:picker.unavailable")}</span>
                </button>
              ))}
            </div>
          </PopoverContent>
        </Popover>
        <a href="#/library" aria-label={t("library")} title={t("library")} className={chip}>
          <Folder aria-hidden />
          <span className="hidden @md:inline">{t("library")}</span>
        </a>
        <MemoryLayer kind="memory" chip={chip} />
        <MemoryLayer kind="folders" chip={chip} />
        <div className="ml-auto flex shrink-0 items-center gap-1">
          {app.files && <OutputsLayer app={app} chat={chat} chip={chip} onOpenTask={openTask} />}
          <Popover open={open} onOpenChange={setOpen}>
            <PopoverTrigger asChild>
              <button
                type="button"
                aria-label={t("tasks")}
                title={t("tasks")}
                aria-description={tasksNeedYou ? t("states.waiting") : undefined}
                ref={taskTrigger}
                data-quick-tasks
                className={chip}
              >
                <span className="relative flex">
                  <ListChecks aria-hidden />
                  {tasksNeedYou && (
                    <span
                      aria-hidden
                      data-quick-tasks-dot
                      className="absolute -top-1 -right-1 size-2 rounded-full bg-warning ring-2 ring-chat-canvas"
                    />
                  )}
                </span>
                <span className="hidden @md:inline">{t("tasks")}</span>
              </button>
            </PopoverTrigger>
            <PopoverContent
              side="top"
              align="end"
              sideOffset={8}
              collisionPadding={12}
              aria-label={t("tasks")}
              data-quick-layer
              // Focus goes to the layer, not into its first field, so a phone's
              // keyboard stays down.
              onOpenAutoFocus={(event) => {
                event.preventDefault();
                (event.currentTarget as HTMLElement).focus();
              }}
              // Focus moved to another entry's layer stays there: brought back here,
              // it would close that one.
              onCloseAutoFocus={(event) => {
                if (document.querySelector("[data-concierge-quick-bar] [data-state=open]")) {
                  event.preventDefault();
                }
              }}
              className="max-h-[min(32rem,var(--radix-popover-content-available-height))] w-88 max-w-[calc(100vw-1.5rem)] gap-0 overflow-hidden rounded-12 p-0 shadow-10"
            >
              <TaskList
                tasks={app.view.snapshot?.tasks}
                selected={app.targetTask ?? null}
                open={openTask}
              />
              {onOpenTasks && (
                <LayerFooter
                  onClick={() => {
                    setOpen(false);
                    onOpenTasks();
                  }}
                >
                  <span>{t("tasks")}</span>
                </LayerFooter>
              )}
            </PopoverContent>
          </Popover>
        </div>
      </div>
    </div>
  );
}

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

function folder(item: MemoryItem) {
  return item.path.split(/[/\\]/).slice(0, -1).join("/");
}

export function Memories({compact = false}: {compact?: boolean}) {
  const {t} = useTranslation("files", {keyPrefix: "memory"});
  const rows = useRows(useBackendStubs().listMemories);
  const [params] = useSearchParams();
  const [editing, setEditing] = useState<string | null | undefined>(compact ? undefined : params.get("id") ?? undefined);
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
      {!compact && rows && rows.length > 0 && <FilesPane rootLabel={t("title")} searchPlaceholder={t("search")}
        rows={rows.map(row => ({id:row.memoryId, name:row.title, path:row.path, text:row.content}))}
        onSelect={setEditing} />}
      {compact && rows && rows.length > 0 && <>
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
      {compact && filtered?.map(row => (
        <button key={row.memoryId} type="button" onClick={() => setEditing(row.memoryId)}
          className="block w-full rounded-8 p-2 text-left hover:bg-surface-hover">
          <strong className="block truncate">{row.title}</strong>
          <span className="line-clamp-2 wrap-anywhere text-muted-foreground">{row.content}</span>
        </button>
      ))}
      {compact && current && <ChatMemoryLayer key={current.memoryId} item={current} onLeave={() => setEditing(undefined)} />}
      {!compact && (editing === null || current) && <MemoryFileSheet item={current ?? null}
        href={current ? "/memory?id=" + encodeURIComponent(current.memoryId) : "/memory"}
        onClose={() => setEditing(undefined)} />}
    </section>
  );
}

export function Folders() {
  const folders = useWorkingFolders({chatId:"workspace", open:true});
  return <WorkingFoldersLayer {...folders} />;
}

function OutputsLayer({
  app,
  chat,
  chip,
  onOpenTask,
}: {
  app: SessionController;
  chat: Transcript;
  chip: string;
  onOpenTask: (taskId: string) => void;
}) {
  const { t } = useTranslation("files", { keyPrefix: "outputs" });
  const [open, setOpen] = useState(false);
  const { messages } = useSyncExternalStore(chat.subscribe, () => chat.view);
  const chatId = app.targetTask ?? "main";
  const tasks = (app.view.snapshot?.tasks ?? []).map((task) => ({
    taskId: task.taskId,
    title: task.title,
    latest: task.latest ?? null,
  }));
  const outputs = projectOutputs(messages, tasks, app.targetTask ?? null);
  const pane = useOutputsPane(chatId, {
    taskChats: !app.targetTask,
    onOpenTaskChat: (taskChatId) => onOpenTask(taskChatId),
  });
  return (
    <OutputSourceContext.Provider
      value={{ app, chatId, outputs, loading: false, unavailable: false }}
    >
      <Popover open={open} onOpenChange={setOpen}>
        <PopoverTrigger asChild>
          <button
            type="button"
            data-quick-outputs
            className={chip}
            title={t("title")}
            aria-label={t("title")}
          >
            <Package aria-hidden />
            <span className="hidden @xl:inline">{t("title")}</span>
          </button>
        </PopoverTrigger>
        <PopoverContent
          side="top"
          align="end"
          sideOffset={8}
          collisionPadding={12}
          aria-label={t("title")}
          data-quick-layer
          onOpenAutoFocus={(event) => {
            event.preventDefault();
            (event.currentTarget as HTMLElement).focus();
          }}
          onCloseAutoFocus={(event) => {
            if (document.querySelector("[data-concierge-quick-bar] [data-state=open]")) {
              event.preventDefault();
            }
          }}
          className="max-h-[min(32rem,var(--radix-popover-content-available-height))] w-88 max-w-[calc(100vw-1.5rem)] gap-0 overflow-hidden rounded-12 p-0 shadow-10"
        >
          <p data-outputs-unavailable className="border-b border-border-subtle px-3 py-2 text-aux text-muted-foreground">
            {t("partial")}
          </p>
          <QuickOutputList
            chatId={chatId}
            onOpen={(outputId) => {
              setOpen(false);
              pane.open(outputId);
            }}
          />
          <LayerFooter
            data-quick-tasks-all={undefined}
            data-all-outputs=""
            onClick={() => {
              setOpen(false);
              pane.open();
            }}
          >
            <span>{t("all")}</span>
          </LayerFooter>
        </PopoverContent>
      </Popover>
      {pane.sheet}
    </OutputSourceContext.Provider>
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
