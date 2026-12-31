import {RomeInputDialog} from "../components/rome-input-dialog";
import {TopicChatArchiveDialog} from "./TopicChatArchiveDialog";
import {TopicChatDeleteDialog} from "./TopicChatDeleteDialog";
import { DraftWorkingFolders } from "../chat/DraftWorkingFolders";
import { useEffect, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { TaskGlyph } from "../tasks/TaskGlyph";
import { useBackendStubs, type ChannelSummary, type TopicSummary } from "../backend-stubs";
import {
  Button,
  Input,
  Dialog,
  DialogTitle,
  DialogDescription,
  Ellipsis,
  ChevronDown,
  ChevronRight,
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";
import { LINK_CLASS, ACTIVE_CLASS, IDLE_CLASS } from "./sidebar-shared";

export type PaTopicAction = "newTopic" | "newChannel" | "rename" | "archive" | "delete" | "pin" | "unpin";

export function TopicActionDialog({
  action,
  title,
  close,
}: {
  action: PaTopicAction;
  title?: string;
  close: () => void;
}) {
  const { t } = useTranslation("common", { keyPrefix: "recentChats" });
  if (action === "delete") return <TopicChatDeleteDialog open name={title ?? ""} onCancel={close} />;
  if (action === "archive") return <TopicChatArchiveDialog open name={title ?? ""} asking={null} onCancel={close} />;
  if (action === "rename") return <RomeInputDialog open title={t(action)} description={t("writeUnavailable")}
    inputLabel={t("name")} initialValue={title ?? ""} onCancel={close} confirmLabel={t(action)} />;
  const editing = action === "newTopic" || action === "newChannel";
  return (
    <Dialog open onClose={close} size="sm">
      <form
        data-topic-draft={action === "newTopic" || undefined}
        className="space-y-4 p-5 text-ui"
        onSubmit={(event) => event.preventDefault()}
      >
        <DialogTitle className="text-section">{t(action)}</DialogTitle>
        {editing ? (
          <Input aria-label={t("name")} defaultValue={title} placeholder={t("name")} />
        ) : (
          <p className="wrap-anywhere">{title}</p>
        )}
        {action === "newTopic" && <DraftWorkingFolders folders={[]} disabled />}
        <DialogDescription className="text-muted-foreground">
          {t("writeUnavailable")}
        </DialogDescription>
        <div className="flex justify-end gap-2">
          <Button type="button" variant="ghost" onClick={close}>
            {t("cancel")}
          </Button>
          <Button type="submit" data-confirm-action disabled>
            {t(action)}
          </Button>
        </div>
      </form>
    </Dialog>
  );
}

function RowActions({
  title,
  children,
  taskId,
  pinned,
}: {
  title: string;
  children: ReactNode;
  taskId?: string;
  pinned?: boolean;
}) {
  const { t } = useTranslation("common", { keyPrefix: "recentChats" });
  const [open, setOpen] = useState(false);
  const [action, setAction] = useState<PaTopicAction>();
  const actions: PaTopicAction[] = [pinned ? "unpin" : "pin", "rename", "archive", "delete"];
  return (
    <div
      className="group/row flex min-w-0 items-center"
      data-recent-task={taskId}
      onContextMenu={(e) => {
        e.preventDefault();
        setOpen(true);
      }}
    >
      {children}
      <Popover open={open} onOpenChange={setOpen}>
        <PopoverTrigger asChild>
          <button
            type="button"
            data-row-menu
            aria-label={t("actions") + " · " + title}
            className="flex size-8 shrink-0 items-center justify-center rounded-8 hover:bg-surface-hover md:[@media(hover:hover)]:opacity-0 group-hover/row:opacity-100 group-focus-within/row:opacity-100 data-[state=open]:opacity-100"
          >
            <Ellipsis className="size-4" />
          </button>
        </PopoverTrigger>
        <PopoverContent align="end" className="grid w-48 gap-1 p-1">
          {actions.map((item) => (
            <Button
              key={item}
              data-action={item}
              variant="ghost"
              className={"justify-start " + (item === "delete" ? "text-destructive-fg" : "")}
              onClick={() => {
                setOpen(false);
                setAction(item);
              }}
            >
              {t(item)}
            </Button>
          ))}
        </PopoverContent>
      </Popover>
      {action && <TopicActionDialog action={action} title={title} close={() => setAction(undefined)} />}
    </div>
  );
}

function ChannelGroups() {
  const { t } = useTranslation("common", { keyPrefix: "recentChats" });
  const backend = useBackendStubs();
  const [expanded, setExpanded] = useState(false);
  const [creating, setCreating] = useState(false);
  const [groups, setGroups] = useState<{
    channels: readonly ChannelSummary[];
    topics: readonly TopicSummary[];
  } | null>();
  useEffect(() => {
    if (!expanded) return;
    let live = true;
    setGroups(undefined);
    void Promise.all([backend.listChannels(), backend.listTopics()])
      .then(([channels, topics]) => {
        if (live) setGroups(channels.ok && topics.ok ? { channels: channels.data, topics: topics.data } : null);
      })
      .catch(() => {
        if (live) setGroups(null);
      });
    return () => {
      live = false;
    };
  }, [backend, expanded]);
  const topics = (id: string | null) =>
    groups?.topics
      .filter((topic) => topic.channelId === id && !topic.archived)
      .sort((a, b) => Number(b.pinned) - Number(a.pinned))
      .map((topic) => (
        <RowActions key={topic.topicId} title={topic.title} pinned={topic.pinned}>
          <span className="min-w-0 flex-1 truncate pl-3 text-ui">{topic.title}</span>
        </RowActions>
      ));
  return (
    <>
      <button
        type="button"
        data-channel-toggle
        className={LINK_CLASS + " " + IDLE_CLASS}
        aria-expanded={expanded}
        onClick={() => setExpanded(!expanded)}
      >
        {expanded ? <ChevronDown className="size-4" /> : <ChevronRight className="size-4" />}
        {t("channels")}
      </button>
      {expanded && (
        <div className="space-y-1 px-2 text-ui">
          {groups === null && (
            <p data-channels-unavailable role="status" className="p-2 text-aux text-muted-foreground">
              {t("channelsUnavailable")}
            </p>
          )}
          {groups?.channels.map((channel) => (
            <details key={channel.channelId} open={!channel.collapsed}>
              <summary className="cursor-pointer truncate py-2">{channel.name}</summary>
              {topics(channel.channelId)}
            </details>
          ))}
          {topics(null)}
          <Button variant="ghost" onClick={() => setCreating(true)}>
            {t("newChannel")}
          </Button>
        </div>
      )}
      {creating && <TopicActionDialog action="newChannel" close={() => setCreating(false)} />}
    </>
  );
}

export function PaRecentTasksSection({
  app,
  children,
  dismiss,
}: {
  app: SessionController;
  children: ReactNode;
  dismiss?: () => void;
}) {
  const { t } = useTranslation();
  const tasks = app.view.snapshot?.tasks;
  return (
    <div data-recent-chats className="mb-2 flex flex-col gap-[var(--row-gap)]">
      {children}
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
      {tasks?.map((task) => (
        <RowActions key={task.taskId} title={task.title} taskId={task.taskId}>
          <button
            type="button"
            aria-pressed={app.targetTask === task.taskId}
            className={
              LINK_CLASS +
              " min-w-0 flex-1 pr-1 " +
              (app.targetTask === task.taskId ? ACTIVE_CLASS : IDLE_CLASS)
            }
            onClick={() => {
              app.selectTask(task.taskId);
              dismiss?.();
            }}
          >
            <TaskGlyph state={task.state} className="size-4" />
            <span className="truncate">{task.title}</span>
          </button>
        </RowActions>
      ))}
      {!tasks && (
        <p role="status" className="px-[var(--row-px)] py-2 text-ui text-muted-foreground">
          {t("unconfirmed")}
        </p>
      )}
    </div>
  );
}
