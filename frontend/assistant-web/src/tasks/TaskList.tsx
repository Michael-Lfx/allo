import {
  ChevronDown,
  Clock,
  Ellipsis,
  Newspaper,
  Pause,
  Play,
  Radio,
  Square,
  Trash2,
  Workflow,
  X,
} from "@flowy/design-system";
import {
  type PointerEvent,
  type ReactNode,
  useEffect,
  useSyncExternalStore,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@flowy/design-system";
import { Skeleton } from "@flowy/design-system";
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@flowy/design-system";
import { cn } from "@flowy/design-system";
import { TaskGlyph } from "./TaskGlyph";
import { formatTaskTime } from "./tasks";
import { describeRoutineTrigger, formatClock } from "./task-list-words";
import { Input } from "@flowy/design-system";
import { actions as taskActions, bindTask, type Task } from "../assistant-api/task";
import type { InputQueue } from "../assistant-api/inputs";
import { QuickTaskList } from "./QuickTaskList";
import { groupTasksForList } from "./tool-tasks";
import type { TaskListTrigger } from "./task-list-words";

type TaskListCheckItem = {kind: "check"; check: {id: string; name: string; at: number | null; waitingFor?: string}};
type TaskListRoutineItem = {kind: "routine"; id: string; name: string; enabled: boolean;
  trigger: TaskListTrigger; nextRunAt: number | null; lastRun?: {status: string}; fromTask?: {title: string}};
type TaskListFollowItem = {kind: "follow"; source: string; target: string; label: string; state: "active" | "unavailable" | "off"};
type TaskListBriefItem = {kind: "brief"; enabled: boolean; times: string[]; nextAt: number | null};
type ScheduledItem = TaskListFollowItem | TaskListRoutineItem | TaskListBriefItem | TaskListCheckItem;
type TaskListItem = ScheduledItem | {kind: "task"; task: Task};

export const ENDED_PAGE = 20;
/** One quiet line under a row's title: its state, then the time that goes with it. */
const stateLine = (...parts: Array<string | null | undefined | false>) =>
  parts.filter(Boolean).join(" · ");

/** One action of a row's ⋯ menu. */
interface RowAction {
  text: string;
  icon: ReactNode;
  destructive?: boolean;
  /** Shown only on a screen without hover, where the row offers it no other way. */
  touchOnly?: boolean;
  onSelect?: () => void;
}

/**
 * A row of the task list, the same for every kind: a mark, the title, and one
 * line of state and time under it. A task chat's row opens its chat when
 * pressed, `to` being the chat. The right side holds only the ⋯ button of the
 * row's actions, shown on hover and focus and always on a touch screen; a
 * pending row keeps it shown and disabled.
 */
function Row({
  glyph,
  title,
  times = [],
  to,
  selected,
  state,
  tone,
  dimmed,
  actions = [],
  pending = false,
  onNavigate,
}: {
  glyph: ReactNode;
  title: string;
  /** The title's tooltip lines, such as when the row ended. */
  times?: string[];
  /** Where pressing the row goes: its task chat. */
  to?: string;
  selected?: boolean;
  state: string;
  tone?: "warning" | "destructive";
  dimmed?: boolean;
  actions?: RowAction[];
  /** An action is under way: the menu stays shown and takes no other. */
  pending?: boolean;
  onNavigate?: () => void;
}) {
  const { t } = useTranslation("chat");
  const titleClass = cn(
    "min-w-0 truncate text-ui",
    dimmed ? "text-muted-foreground" : "text-foreground",
  );
  const titleEl = <span className={titleClass}>{title}</span>;
  return (
    <li
      data-task-list-row={to ?? ""}
      className={cn(
        "group/row relative flex min-h-12 items-center gap-3 px-3 py-2 transition-colors hover:bg-surface-hover",
      )}
    >
      <span className={cn("flex shrink-0", dimmed && "opacity-60")}>{glyph}</span>
      <div className="min-w-0 flex-1">
        <div className="flex min-w-0 items-center gap-1">
          {to ? (
            // The whole row is the link: its box covers the row, and the
            // menu sits above it.
            <button
              type="button"
              aria-pressed={selected}
              onClick={onNavigate}
              className={cn(
                titleClass,
                "outline-none outline-1 -outline-offset-1 outline-transparent after:absolute after:inset-0 focus-visible:after:outline-solid focus-visible:after:outline-1 focus-visible:after:-outline-offset-1 focus-visible:after:outline-ring/50",
              )}
            >
              {title}
            </button>
          ) : times.length > 0 ? (
            <Tooltip>
              <TooltipTrigger asChild>{titleEl}</TooltipTrigger>
              <TooltipContent side="top" align="start">
                {times.map((line) => (
                  <div key={line}>{line}</div>
                ))}
              </TooltipContent>
            </Tooltip>
          ) : (
            titleEl
          )}
        </div>
        {state ? (
          <div
            className={cn(
              "truncate text-aux",
              tone === "warning"
                ? "text-warning"
                : tone === "destructive"
                  ? "text-destructive"
                  : "text-muted-foreground",
            )}
          >
            {state}
          </div>
        ) : null}
      </div>
      {actions.length > 0 ? (
        <DropdownMenu modal={false}>
          <DropdownMenuTrigger asChild>
            <button
              type="button"
              aria-label={t("concierge.taskList.actions.more", { title })}
              disabled={pending}
              className={cn(
                "relative z-10 flex size-7 shrink-0 items-center justify-center rounded-6 text-muted-foreground outline-none transition-[opacity,color,background-color] hover:bg-surface-active hover:text-foreground focus-visible:outline-solid focus-visible:outline-1 focus-visible:outline-ring/50 disabled:pointer-events-none data-[state=open]:bg-surface-active data-[state=open]:text-foreground data-[state=open]:opacity-100",
                !pending &&
                  "touch-show opacity-0 focus-visible:opacity-100 group-hover/row:opacity-100",
              )}
            >
              <Ellipsis className="size-4" aria-hidden />
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuContent side="bottom" align="end" className="min-w-[160px]">
            {actions.map((action) => (
              <DropdownMenuItem
                key={action.text}
                variant={action.destructive ? "destructive" : undefined}
                className={cn(action.touchOnly && "hidden [@media(hover:none)]:flex")}
                onPointerDown={pressedOnItem}
                onPointerUp={releasedOnItem}
                disabled={!action.onSelect}
                onSelect={action.onSelect}
              >
                {action.icon}
                {action.text}
              </DropdownMenuItem>
            ))}
          </DropdownMenuContent>
        </DropdownMenu>
      ) : null}
    </li>
  );
}

/**
 * A row's menu item acts only on a press that started on it. Radix also
 * selects an item on a release with no press on it, so a press elsewhere
 * that ends over a menu just opened would act with no click on the item.
 */
const PRESSED_ON_ITEM = "taskListPressed";
function pressedOnItem(event: PointerEvent<HTMLDivElement>) {
  event.currentTarget.dataset[PRESSED_ON_ITEM] = "true";
}
function releasedOnItem(event: PointerEvent<HTMLDivElement>) {
  const pressed = event.currentTarget.dataset[PRESSED_ON_ITEM] === "true";
  delete event.currentTarget.dataset[PRESSED_ON_ITEM];
  // A prevented release stops Radix selecting the item on it.
  if (!pressed) event.preventDefault();
}

/** What a row is doing while its action is under way, as its line says it. */
type Pending =
  | "stopping"
  | "finishing"
  | "cancelling"
  | "pausing"
  | "resuming"
  | "deleting"
  | "unfollowing";

const actionIcon = "size-3.5 shrink-0";

const noSubscription = () => () => {};

function TaskRow({task, queue, selected, onNavigate}: {
  task: Task;
  queue?: InputQueue;
  selected: boolean;
  onNavigate: () => void;
}) {
  const { t } = useTranslation("chat");
  const read = () => queue?.get(task.taskId);
  const attempt = useSyncExternalStore(queue?.subscribe ?? noSubscription, read, read);
  const pending = attempt?.status === "pending" || attempt?.status === "unknown";
  const actions: RowAction[] = [];
  for (const kind of taskActions(task)) {
    if (!queue || (kind !== "pause" && kind !== "resume" && kind !== "stop")) continue;
    const input = bindTask(task, kind);
    const Icon = kind === "pause" ? Pause : kind === "resume" ? Play : Square;
    actions.push({
      text: t(`concierge.taskList.actions.${kind}`),
      icon: <Icon className={actionIcon} aria-hidden />,
      destructive: kind === "stop",
      onSelect: () => void queue.submit(input),
    });
  }
  return (
    <Row
      glyph={<TaskGlyph state={task.state} />}
      title={task.title}
      to={task.taskId}
      selected={selected}
      state={stateLine(
        t("common:states." + task.state),
        "v" + task.revision,
        BigInt(task.received) < BigInt(task.revision) && t("common:awaitReceipt"),
        task.progress,
        attempt?.status === "unknown" && t("common:unconfirmed"),
      )}
      tone={task.state === "waiting" ? "warning" : task.state === "failed" ? "destructive" : undefined}
      dimmed={task.state === "stopped" || task.state === "finished"}
      actions={actions}
      pending={pending}
      onNavigate={onNavigate}
    />
  );
}

function CheckRow({
  item,
  now,
  pending,
  onCancel,
}: {
  item: TaskListCheckItem;
  now: number;
  pending: Pending | undefined;
  onCancel?: () => void;
}) {
  const { t, i18n } = useTranslation("chat");
  const { check } = item;
  const when = check.at === null ? null : formatTaskTime(check.at, now, i18n.language);
  return (
    <Row
      glyph={<Clock className="size-4 shrink-0 text-subtle-foreground" aria-hidden />}
      title={check.name}
      state={
        pending
          ? t(`concierge.taskList.pending.${pending}`)
          : check.waitingFor
            ? stateLine(t("concierge.taskList.check.waiting", { what: check.waitingFor }), when)
            : when
              ? t("concierge.taskList.task.checksIn", { when })
              : ""
      }
      actions={[
        {
          text: t("concierge.taskList.actions.cancel"),
          icon: <X className={actionIcon} aria-hidden />,
          onSelect: onCancel,
        },
      ]}
      pending={pending !== undefined}
    />
  );
}

/** A follow is named by what it follows, or by its service when that has no name. */
const followTitle = (item: TaskListFollowItem) => item.target || item.label;

function FollowRow({
  item,
  pending,
  onUnfollow,
}: {
  item: TaskListFollowItem;
  pending: Pending | undefined;
  onUnfollow?: () => void;
}) {
  const { t } = useTranslation("chat");
  // Core says whether the follow's service delivers it now.
  const { state } = item;
  return (
    <Row
      glyph={<Radio className="size-4 shrink-0 text-subtle-foreground" aria-hidden />}
      title={followTitle(item)}
      state={
        pending
          ? t(`concierge.taskList.pending.${pending}`)
          : stateLine(
              item.target && item.label,
              state === "unavailable"
                ? t("concierge.taskList.follow.unavailable")
                : state === "off" && t("concierge.taskList.follow.off"),
            )
      }
      dimmed={state !== "active"}
      actions={[
        {
          text: t("concierge.taskList.actions.unfollow"),
          icon: <X className={actionIcon} aria-hidden />,
          onSelect: onUnfollow,
        },
      ]}
      pending={pending !== undefined}
    />
  );
}

function RoutineRow({
  item,
  now,
  pending,
  onToggle,
  onDelete,
}: {
  item: TaskListRoutineItem;
  now: number;
  pending: Pending | undefined;
  onToggle?: () => void;
  onDelete?: () => void;
}) {
  const { t, i18n } = useTranslation("chat");
  const failed = item.lastRun?.status === "error";
  return (
    <Row
      glyph={<Workflow className="size-4 shrink-0 text-subtle-foreground" aria-hidden />}
      title={item.name}
      state={
        pending
          ? t(`concierge.taskList.pending.${pending}`)
          : stateLine(
              describeRoutineTrigger(item.trigger, t, i18n.language),
              !item.enabled && t("concierge.taskList.routine.paused"),
              item.nextRunAt !== null && formatTaskTime(item.nextRunAt, now, i18n.language),
              failed && t("concierge.taskList.routine.lastFailed"),
              item.fromTask &&
                t("concierge.taskList.routine.fromTask", { title: item.fromTask.title }),
            )
      }
      tone={failed && !pending ? "destructive" : undefined}
      dimmed={!item.enabled}
      actions={[
        item.enabled
          ? {
              text: t("concierge.taskList.actions.pause"),
              icon: <Pause className={actionIcon} aria-hidden />,
              onSelect: onToggle,
            }
          : {
              text: t("concierge.taskList.actions.resume"),
              icon: <Play className={actionIcon} aria-hidden />,
              onSelect: onToggle,
            },
        {
          text: t("concierge.taskList.actions.delete"),
          icon: <Trash2 className={actionIcon} aria-hidden />,
          destructive: true,
          onSelect: onDelete,
        },
      ]}
      pending={pending !== undefined}
    />
  );
}

/**
 * The owner's daily briefs: when they come, paused or when the next comes.
 * One Pause covers every time, and it has no Delete: the Concierge changes
 * the times.
 */
function BriefRow({
  item,
  now,
  pending,
  onToggle,
}: {
  item: TaskListBriefItem;
  now: number;
  pending: Pending | undefined;
  onToggle?: () => void;
}) {
  const { t, i18n } = useTranslation("chat");
  const times = new Intl.ListFormat(i18n.language, { style: "short", type: "unit" }).format(
    item.times.map((time) => formatClock(time, i18n.language)),
  );
  return (
    <Row
      glyph={<Newspaper className="size-4 shrink-0 text-subtle-foreground" aria-hidden />}
      title={t("concierge.taskList.brief.title")}
      state={
        pending
          ? t(`concierge.taskList.pending.${pending}`)
          : stateLine(
              t("concierge.taskList.schedule.daily", { time: times }),
              !item.enabled && t("concierge.taskList.routine.paused"),
              item.nextAt !== null && formatTaskTime(item.nextAt, now, i18n.language),
            )
      }
      dimmed={!item.enabled}
      actions={[
        item.enabled
          ? {
              text: t("concierge.taskList.actions.pause"),
              icon: <Pause className={actionIcon} aria-hidden />,
              onSelect: onToggle,
            }
          : {
              text: t("concierge.taskList.actions.resume"),
              icon: <Play className={actionIcon} aria-hidden />,
              onSelect: onToggle,
            },
      ]}
      pending={pending !== undefined}
    />
  );
}
const itemKey = (item: TaskListItem) =>
  item.kind === "task"
    ? `task:${item.task.taskId}`
    : item.kind === "check"
      ? `check:${item.check.id}`
      : item.kind === "follow"
        ? `follow:${item.source}:${item.target}`
        : item.kind === "brief"
          ? "brief"
          : `routine:${item.id}`;

/** Three placeholder rows while the first read is on its way, so the panel is never blank. */
function LoadingRows() {
  const { t } = useTranslation("chat");
  return (
    <div role="status" aria-label={t("concierge.taskList.loading")} className="px-4 pb-6 pt-4">
      <Skeleton className="mb-2 ml-3 h-3 w-20" />
      <div className="divide-y divide-border overflow-hidden rounded-12 border border-border bg-surface">
        {[0, 1, 2].map((row) => (
          <div key={row} className="flex min-h-12 items-center gap-3 px-3 py-2">
            <Skeleton className="size-4 rounded-full" />
            <div className="flex flex-1 flex-col gap-2">
              <Skeleton className="h-3 w-2/3" />
              <Skeleton className="h-2.5 w-1/3" />
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}

interface TaskListProps {
  tasks: Task[] | undefined;
  selected: string | null;
  open: (id: string) => void;
  variant?: "quick" | "panel" | "center";
  onOpenAll?: () => void;
  queue?: InputQueue;
  scheduled?: ScheduledItem[];
}

export function TaskList({tasks, selected, open, variant = "quick", onOpenAll, queue, scheduled}: TaskListProps) {
  const { t } = useTranslation("chat");
  const [endedOpen, setEndedOpen] = useState(true);
  const [limit, setLimit] = useState(ENDED_PAGE);
  const [now, setNow] = useState(Date.now);
  const [search, setSearch] = useState("");
  const [state, setState] = useState("");
  useEffect(() => {
    if (!scheduled?.length) return;
    const timer = setInterval(() => setNow(Date.now()), 30_000);
    return () => clearInterval(timer);
  }, [scheduled]);

  if (variant === "quick") return <>
    <QuickTaskList tasks={tasks} selected={selected} open={open}/>
    {!!tasks?.length && onOpenAll && <button type="button" data-task-list-open-all className="w-full py-2 text-ui"
      onClick={onOpenAll}>{t("common:tasks")}</button>}
  </>;
  if (!tasks) return <LoadingRows />;
  const states = ["queued", "running", "waiting", "paused", "stopped", "failed", "finished", "unknown"];
  const query = search.trim().toLowerCase();
  const results = tasks.filter(task => (!state || task.state === state) &&
    [task.title, task.progress].some(value => value?.toLowerCase().includes(query)));
  const groups: {key: string; items: TaskListItem[]}[] = groupTasksForList(results).map(group => ({
    key: group.key,
    items: group.tasks.map(task => ({kind: "task", task})),
  }));
  if (scheduled?.length && !state && !query) {
    const index = groups.findIndex(group => group.key === "ended");
    groups.splice(index < 0 ? groups.length : index, 0, {key: "scheduled", items: scheduled});
  }
  const data = {groups};
  const row = (item: TaskListItem) => {
    const key = itemKey(item);
    switch (item.kind) {
      case "task":
        return (
          <TaskRow
            key={key}
            queue={queue}
            task={item.task}
            selected={item.task.taskId === selected}
            onNavigate={() => open(item.task.taskId)}
          />
        );
      case "check":
        return (
          <CheckRow
            key={key}
            item={item}
            now={now}
            pending={undefined}
          />
        );
      case "follow":
        return (
          <FollowRow
            key={key}
            item={item}
            pending={undefined}
          />
        );
      case "routine":
        return (
          <RoutineRow
            key={key}
            item={item}
            now={now}
            pending={undefined}
          />
        );
      case "brief":
        return (
          <BriefRow
            key={key}
            item={item}
            now={now}
            pending={undefined}
          />
        );
    }
  };

  return (
    <TooltipProvider delayDuration={500}>
      {variant === "center" && (

      <div className="flex items-center gap-2">
        <Input type="search" className="min-w-0 flex-1" aria-label={t("routines:searchTasks")}
          placeholder={t("routines:searchTasks")} value={search} onChange={e => setSearch(e.target.value)} />
        <select className="max-w-[45%] rounded-8 border border-border bg-surface p-2 text-ui"
          value={state} aria-label={t("routines:allStates")} onChange={e => setState(e.target.value)}>
          <option value="">{t("routines:allStates")}</option>
          {states.map(key => <option key={key} value={key}>{t("common:states." + key)}</option>)}
        </select>
      </div>
      )}
      {data.groups.length === 0 ? (
        <p className="px-4 py-6 text-center text-ui text-muted-foreground">
          {t("concierge.taskList.empty")}
        </p>
      ) : (
        <div className="flex flex-col gap-5 px-4 pb-6 pt-4">
          {data.groups.map((group) => {
            const folds = group.key === "ended";
            const open = !folds || endedOpen;
            const heading = group.key === "scheduled" ? t("concierge.taskList.groups.scheduled") : t("common:taskGroups." + group.key);
            const items = folds ? group.items.slice(0, limit) : group.items;
            const total = group.items.length;
            const more = total - items.length;
            return (
              <section key={group.key} aria-label={heading} data-task-list-group={group.key}>
                {folds ? (
                  <button
                    type="button"
                    aria-expanded={open}
                    onClick={() => setEndedOpen((value) => !value)}
                    className="mb-2 flex items-center gap-1 px-3 text-aux text-muted-foreground outline-none outline-1 -outline-offset-1 outline-transparent transition-colors hover:text-foreground focus-visible:outline-solid focus-visible:outline-ring/50"
                  >
                    <ChevronDown
                      className={cn("size-3 shrink-0 transition-transform", !open && "-rotate-90")}
                      aria-hidden
                    />
                    {heading} <span className="tabular-nums text-subtle-foreground">{total}</span>
                  </button>
                ) : (
                  <h3 className="mb-2 px-3 text-aux text-muted-foreground">{heading}</h3>
                )}
                {open ? (
                  <ul className="divide-y divide-border overflow-hidden rounded-12 border border-border bg-surface">
                    {items.map(row)}
                    {more > 0 ? (
                      <li>
                        <button
                          type="button"
                          onClick={() => setLimit(value => value + ENDED_PAGE)}
                          className="flex min-h-10 w-full items-center justify-center text-aux text-muted-foreground outline-none outline-1 -outline-offset-1 outline-transparent transition-colors hover:bg-surface-hover hover:text-foreground focus-visible:outline-solid focus-visible:outline-ring/50"
                        >
                          {t("concierge.taskList.showMore", { count: Math.min(more, ENDED_PAGE) })}
                        </button>
                      </li>
                    ) : null}
                  </ul>
                ) : null}
              </section>
            );
          })}
        </div>
      )}
    </TooltipProvider>
  );
}
