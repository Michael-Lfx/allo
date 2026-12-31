import { DraftWorkingFolders } from "../chat/DraftWorkingFolders";
import { useEffect, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { TaskGlyph } from "../tasks/TaskGlyph";
import { useBackendStubs, type ChannelSummary, type TopicSummary } from "../backend-stubs";
import { Button, Input, Kbd, Dialog, DialogTitle, DialogDescription, Ellipsis, ChevronDown, ChevronRight,
  Popover, PopoverContent, PopoverTrigger, MessageSquare, IconButton, X, TooltipProvider, ScrollArea } from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";
import { LINK_CLASS, ACTIVE_CLASS, IDLE_CLASS } from "./sidebar-shared";
export interface RecentChatsProps {
  app: SessionController;
  onCreate: () => void;
  dismiss?: () => void;
  /** Extra buttons after the list's own, such as the shell's collapse control. */
  headerControls?: ReactNode;
  /** A control before the title, such as the phone drawer's way back to the rail. */
  headerLeading?: ReactNode;
  /** Sit closer to the top, where a title bar above already holds the window's edge. */
  belowTitlebar?: boolean;
}

// The sidebar's second column: the header stays put while the list scrolls.
export function RecentChats({
  app,
  onCreate,
  dismiss,
  headerControls,
  headerLeading,
  belowTitlebar = false,
}: RecentChatsProps) {
  const { t } = useTranslation();
  const title = t("recentChats.conversations");
  const compactHeader = false;
  const tasks = app.view.snapshot?.tasks;
  return (
    <TooltipProvider delayDuration={300} skipDelayDuration={0}>
      <div className="flex min-h-0 flex-1 flex-col">
        {/* Centred 28px from the top, the line the rail's logo and a chat's
            header sit on too. A compact header's 28px rows end 6px above
            New topic: the list moves up under the header's empty foot. */}
        <div
          className={`flex shrink-0 items-center justify-between pl-[var(--row-px-sm)] pr-3 ${belowTitlebar ? "pt-2 pb-3" : compactHeader ? "-mb-2 h-14" : "h-14"}`}
        >
          <div className={`flex min-w-0 items-center gap-1 ${compactHeader ? "h-7" : "h-10"}`}>
            {headerLeading}
            <span
              className={`truncate text-section text-foreground ${headerLeading ? "" : "pl-3"}`}
            >
              {title}
            </span>
          </div>
          <div className={`flex shrink-0 items-center gap-1 ${compactHeader ? "h-7" : "h-10"}`}>
            {dismiss && <IconButton label={t("shell.close")} icon={<X />} onClick={dismiss} />}
            {headerControls}
          </div>
        </div>
        <div className="flex min-h-0 flex-1 flex-col">
          <ScrollArea
            className="min-h-0 flex-1"
            viewportClassName={`px-2 pb-3 ${compactHeader ? "pt-0" : "pt-2"}`}
          >
            <div data-recent-chats className="flex flex-col gap-[var(--row-gap)]">
              <button type="button" data-new-topic className={LINK_CLASS + " " + IDLE_CLASS}
                aria-keyshortcuts="Control+Shift+O" onClick={onCreate}>
                <MessageSquare className="size-4 shrink-0" />
                <span className="min-w-0 flex-1 truncate">{t("recentChats.newTopic")}</span>
                <Kbd className="hidden md:inline-flex">Ctrl ⇧ O</Kbd>
              </button>
              <ChannelGroups />
              <button
                type="button"
                aria-pressed={!app.targetTask}
                className={LINK_CLASS + " " + (!app.targetTask ? ACTIVE_CLASS : IDLE_CLASS)}
                onClick={() => {
                  app.selectTask();
                  dismiss?.();
                }}
              >
                {t("pa.chat")}
              </button>
              <div className="mt-2 px-3 text-aux text-muted-foreground">{t("tasks")}</div>
              {tasks?.map(task => (
                <RowActions key={task.taskId} title={task.title} taskId={task.taskId}>
                  <button type="button" aria-pressed={app.targetTask === task.taskId}
                    className={LINK_CLASS + " min-w-0 flex-1 pr-1 " + (app.targetTask === task.taskId ? ACTIVE_CLASS : IDLE_CLASS)}
                    onClick={() => {app.selectTask(task.taskId); dismiss?.();}}>
                    <TaskGlyph state={task.state} className="size-4" />
                    <span className="truncate">{task.title}</span>
                  </button>
                </RowActions>
              ))}
            </div>
            {!tasks && <p role="status" className="px-[var(--row-px)] py-2 text-ui text-muted-foreground">{t("unconfirmed")}</p>}
          </ScrollArea>
        </div>
      </div>
    </TooltipProvider>
  );
}

type Action = "newTopic" | "newChannel" | "rename" | "archive" | "delete" | "pin" | "unpin";

export function TopicActionDialog({action, title, close}: {action:Action; title?:string; close:()=>void}) {
  const {t} = useTranslation("common", {keyPrefix:"recentChats"});
  const editing = action === "newTopic" || action === "newChannel" || action === "rename";
  return (
    <Dialog open onClose={close} size="sm">
      <form data-topic-draft={action === "newTopic" || undefined}
        className="space-y-4 p-5 text-ui" onSubmit={event => event.preventDefault()}>
        <DialogTitle className="text-section">{t(action)}</DialogTitle>
        {editing ? <Input aria-label={t("name")} defaultValue={title} placeholder={t("name")} />
          : <p className="wrap-anywhere">{title}</p>}
        {action === "newTopic" && <DraftWorkingFolders folders={[]} disabled />}
        <DialogDescription className="text-muted-foreground">
          {t(action === "delete" ? "deleteUnavailable" : "writeUnavailable")}
        </DialogDescription>
        <div className="flex justify-end gap-2">
          <Button type="button" variant="ghost" onClick={close}>{t("cancel")}</Button>
          <Button type="submit" data-confirm-action disabled>{t(action)}</Button>
        </div>
      </form>
    </Dialog>
  );
}

function RowActions({title, children, taskId, pinned}: {
  title:string; children:ReactNode; taskId?:string; pinned?:boolean;
}) {
  const {t} = useTranslation("common", {keyPrefix:"recentChats"});
  const [open,setOpen] = useState(false);
  const [action,setAction] = useState<Action>();
  const actions:Action[] = [pinned ? "unpin" : "pin", "rename", "archive", "delete"];
  return (
    <div className="group/row flex min-w-0 items-center" data-recent-task={taskId}
      onContextMenu={e => {e.preventDefault(); setOpen(true);}}>
      {children}
      <Popover open={open} onOpenChange={setOpen}>
        <PopoverTrigger asChild>
          <button type="button" data-row-menu aria-label={t("actions") + " · " + title}
            className="flex size-8 shrink-0 items-center justify-center rounded-8 hover:bg-surface-hover md:[@media(hover:hover)]:opacity-0 group-hover/row:opacity-100 group-focus-within/row:opacity-100 data-[state=open]:opacity-100">
            <Ellipsis className="size-4" />
          </button>
        </PopoverTrigger>
        <PopoverContent align="end" className="grid w-48 gap-1 p-1">
          {actions.map(item => (
            <Button key={item} data-action={item} variant="ghost"
              className={"justify-start " + (item === "delete" ? "text-destructive-fg" : "")}
              onClick={() => {setOpen(false); setAction(item);}}>{t(item)}</Button>
          ))}
        </PopoverContent>
      </Popover>
      {action && <TopicActionDialog action={action} title={title} close={() => setAction(undefined)} />}
    </div>
  );
}

function ChannelGroups() {
  const {t} = useTranslation("common", {keyPrefix:"recentChats"});
  const backend = useBackendStubs();
  const [expanded,setExpanded] = useState(false);
  const [creating,setCreating] = useState(false);
  const [groups,setGroups] = useState<{channels:readonly ChannelSummary[]; topics:readonly TopicSummary[]} | null>();
  useEffect(() => {
    if (!expanded) return;
    let live = true;
    setGroups(undefined);
    void Promise.all([backend.listChannels(),backend.listTopics()]).then(([channels,topics]) => {
      if (live) setGroups(channels.ok && topics.ok ? {channels:channels.data,topics:topics.data} : null);
    }).catch(() => { if (live) setGroups(null); });
    return () => { live = false; };
  }, [backend,expanded]);
  const topics = (id:string|null) => groups?.topics
    .filter(topic => topic.channelId === id && !topic.archived)
    .sort((a,b) => Number(b.pinned)-Number(a.pinned))
    .map(topic => (
      <RowActions key={topic.topicId} title={topic.title} pinned={topic.pinned}>
        <span className="min-w-0 flex-1 truncate pl-3 text-ui">{topic.title}</span>
      </RowActions>
    ));
  return <>
    <button type="button" data-channel-toggle className={LINK_CLASS + " " + IDLE_CLASS}
      aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
      {expanded ? <ChevronDown className="size-4"/> : <ChevronRight className="size-4"/>}
      {t("channels")}
    </button>
    {expanded && <div className="space-y-1 px-2 text-ui">
      {groups === null && <p data-channels-unavailable role="status" className="p-2 text-aux text-muted-foreground">
        {t("channelsUnavailable")}
      </p>}
      {groups?.channels.map(channel => (
        <details key={channel.channelId} open={!channel.collapsed}>
          <summary className="cursor-pointer truncate py-2">{channel.name}</summary>
          {topics(channel.channelId)}
        </details>
      ))}
      {topics(null)}
      <Button variant="ghost" onClick={() => setCreating(true)}>{t("newChannel")}</Button>
    </div>}
    {creating && <TopicActionDialog action="newChannel" close={() => setCreating(false)} />}
  </>;
}
