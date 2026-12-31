import { useSyncExternalStore } from "react";
import { Badge, Button, cn, FileText, type BadgeProps } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import type { InputQueue, Intent } from "../assistant-api/inputs";
import { actions, bindTask, type Task } from "../assistant-api/task";
import { ErrorEventView } from "../chat/ErrorEventView";
import { ApprovalCard } from "../tasks/approval/ApprovalCard";
import { QuestionCard } from "../chat/entries/QuestionCard";
import { SettledCard } from "../chat/entries/SettledCard";

export interface TaskChatCardProps {
  task: Task;
  queue: InputQueue;
  onOpenTask?: (taskId: string) => void;
  errorCode?: string;
  variant?: "header" | "embedded";
}

type BadgeVariant = NonNullable<BadgeProps["variant"]>;

const STATE_BADGE: Record<Task["state"], BadgeVariant> = {
  queued: "muted",
  running: "info",
  waiting: "warning",
  paused: "outline",
  stopped: "muted",
  failed: "destructive",
  finished: "success",
  unknown: "muted",
};

function TaskStateGlyph({ state, className }: { state: Task["state"]; className?: string }) {
  // Only an actively running task spins; queued tasks remain static so queued is never read as running.
  if (state === "running") {
    return (
      <span className={cn("rome-status-spin flex size-4 shrink-0", className)} aria-hidden>
        <svg viewBox="0 0 16 16" fill="none" className="size-full text-running/80">
          <circle
            cx="8"
            cy="8"
            r="5.5"
            stroke="currentColor"
            strokeOpacity="0.2"
            strokeWidth="1.75"
          />
          <path
            d="M8 2.5A5.5 5.5 0 1 1 2.5 8"
            stroke="currentColor"
            strokeWidth="1.75"
            strokeLinecap="round"
          />
        </svg>
      </span>
    );
  }

  const tone =
    state === "waiting"
      ? "text-warning/80"
      : state === "paused"
        ? "text-warning-fg"
        : state === "finished"
          ? "text-success/80"
          : state === "failed"
            ? "text-destructive/80"
            : "text-subtle-foreground";

  return (
    <svg
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={2}
      strokeLinecap="round"
      strokeLinejoin="round"
      className={cn("size-4 shrink-0", tone, className)}
      aria-hidden
    >
      {state === "waiting" ? (
        <>
          <circle cx="12" cy="12" r="10" />
          <line x1="12" x2="12" y1="8" y2="12" />
          <line x1="12" x2="12.01" y1="16" y2="16" />
        </>
      ) : state === "queued" ? (
        <>
          <circle cx="12" cy="12" r="10" />
          <polyline points="12 6 12 12 16 14" />
        </>
      ) : state === "paused" ? (
        <>
          <circle cx="12" cy="12" r="10" />
          <line x1="10" x2="10" y1="15" y2="9" />
          <line x1="14" x2="14" y1="15" y2="9" />
        </>
      ) : state === "finished" ? (
        <>
          <circle cx="12" cy="12" r="10" />
          <path d="m9 12 2 2 4-4" />
        </>
      ) : state === "stopped" ? (
        <>
          <circle cx="12" cy="12" r="10" />
          <rect width="6" height="6" x="9" y="9" rx="1" />
        </>
      ) : state === "failed" ? (
        <>
          <circle cx="12" cy="12" r="10" />
          <path d="m15 9-6 6" />
          <path d="m9 9 6 6" />
        </>
      ) : (
        <circle cx="12" cy="12" r="10" />
      )}
    </svg>
  );
}

function ClockMark({ className }: { className?: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={2}
      strokeLinecap="round"
      strokeLinejoin="round"
      className={className}
      aria-hidden
    >
      <circle cx="12" cy="12" r="10" />
      <polyline points="12 6 12 12 16 14" />
    </svg>
  );
}

/**
 * Authoritative task state, revision receipt, delivery fact, and waiting card
 * view. Consumes only confirmed `Task` snapshots and submits version/wait-bound
 * intents via `InputQueue` without inventing lifecycle states or replaying writes.
 */
export function TaskChatCard({
  task,
  queue,
  onOpenTask,
  errorCode,
  variant = "header",
}: TaskChatCardProps) {
  const { t } = useTranslation();
  const snapshotAttempt = () => queue.get(task.taskId);
  const current = useSyncExternalStore(queue.subscribe, snapshotAttempt, snapshotAttempt);
  const kinds = actions(task);
  const blocked = current?.status === "pending" || current?.status === "unknown";
  const waiting =
    task.state === "waiting" && task.waiting && task.waiting.prompt.trim().length > 0
      ? task.waiting
      : null;
  const answered = Boolean(waiting && kinds.length > 0 && queue.answered(bindTask(task, kinds[0])));
  const awaitingReceipt = BigInt(task.revision) > BigInt(task.received);
  const controls = kinds.filter(
    (k): k is "pause" | "resume" | "stop" => k === "pause" || k === "stop" || k === "resume",
  );
  const showApproval = Boolean(!answered && waiting?.kind === "approval" && kinds.includes("approve"));
  const showQuestion = Boolean(!answered && waiting?.kind === "information");
  const hasOpenWait = showApproval || showQuestion;
  const shownError = errorCode ?? (variant === "embedded" ? current?.error : undefined);
  const lookupAction =
    current?.status === "unknown" && (variant === "embedded" || errorCode === "UNCONFIRMED")
      ? () => void queue.lookup(task.taskId)
      : undefined;

  function act(kind: Intent["kind"]) {
    if (!blocked && kinds.includes(kind)) void queue.submit(bindTask(task, kind));
  }

  const embedded = variant === "embedded";

  return (
    <section
      data-task-card={task.taskId}
      data-task-state={task.state}
      data-task-revision={task.revision}
      data-task-received={task.received}
      data-task-variant={variant}
      data-submission-status={current?.status}
      aria-busy={blocked || undefined}
      className={cn(
        "min-w-0 rounded-16 border border-border bg-surface",
        embedded
          ? "w-full max-w-md space-y-3 px-3 py-2 has-[[data-chat-task-open]]:max-w-[min(100%,var(--container-2xl))]"
          : "mx-3 mb-2 max-h-[42%] shrink-0 space-y-2.5 overflow-y-auto px-4 py-3 @lg/chat:mx-6",
      )}
    >
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-1 items-center gap-2.5">
          <TaskStateGlyph state={task.state} />
          <div className="flex min-w-0 flex-1 flex-col gap-0.5">
            {embedded ? (
              <span className="truncate text-ui font-medium text-foreground">{task.title}</span>
            ) : null}
            <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
              <Badge variant={STATE_BADGE[task.state]} className="shrink-0">
                {t("states." + task.state)}
              </Badge>
              <span
                data-task-versions=""
                className="font-mono text-aux text-muted-foreground tabular-nums"
              >
                {t("version")} {task.revision} · {t("received")} {task.received}
              </span>
            </div>
          </div>
        </div>
        {onOpenTask || controls.length > 0 ? (
          <div className="flex shrink-0 flex-wrap items-center gap-1.5">
            {controls.map((kind) => (
              <Button
                key={kind}
                type="button"
                variant="outline"
                size="sm"
                disabled={blocked}
                onClick={() => act(kind)}
              >
                {t("action." + kind)}
              </Button>
            ))}
            {onOpenTask ? (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="shrink-0"
                onClick={() => onOpenTask(task.taskId)}
              >
                {t("openTask")}
              </Button>
            ) : null}
          </div>
        ) : null}
      </div>

      {awaitingReceipt ? (
        <div
          data-task-await-receipt=""
          className="flex items-start gap-2 rounded-8 border border-info-border bg-info-bg px-3 py-2 text-aux text-info-fg"
        >
          <ClockMark className="mt-0.5 size-3.5 shrink-0" />
          <p className="min-w-0 flex-1 whitespace-pre-wrap wrap-anywhere">{t("awaitReceipt")}</p>
        </div>
      ) : null}

      {task.progress ? (
        <p className="whitespace-pre-wrap wrap-anywhere text-ui text-muted-foreground">
          {task.progress}
        </p>
      ) : null}

      {task.latest ? (
        <div
          data-task-latest={task.latest.assetId}
          data-task-latest-revision={task.latest.revision}
          className="flex min-w-0 flex-wrap items-center gap-2 rounded-8 border border-success-border bg-success-bg/60 px-3 py-1.5 text-aux text-success-fg"
        >
          <FileText className="size-3.5 shrink-0" aria-hidden />
          <span className="min-w-0 truncate font-medium text-foreground">{task.latest.name}</span>
          <span className="font-mono text-aux text-muted-foreground">
            v{task.latest.revision}
          </span>
        </div>
      ) : null}

      {waiting ? (
        <div
          data-chat-task-waiting={hasOpenWait ? task.taskId : undefined}
          data-chat-task-open={hasOpenWait ? "" : undefined}
          className="min-w-0 wrap-anywhere"
        >
          {answered ? (
            <SettledCard
              title={waiting.prompt}
              outcome={t("waitSubmitted")}
              full={
                waiting.kind === "approval" ? (
                  <ApprovalCard
                    prompt={waiting.prompt}
                    waitId={waiting.waitId}
                    disabled
                    readOnly
                    answer={() => {}}
                  />
                ) : (
                  <QuestionCard prompt={waiting.prompt} waitId={waiting.waitId} readOnly />
                )
              }
            />
          ) : showApproval ? (
            <ApprovalCard
              key={waiting.waitId}
              prompt={waiting.prompt}
              waitId={waiting.waitId}
              revision={task.revision}
              disabled={blocked}
              showBadge={false}
              answer={act}
            />
          ) : showQuestion ? (
            <QuestionCard prompt={waiting.prompt} waitId={waiting.waitId} />
          ) : null}
        </div>
      ) : null}

      {embedded && current?.status === "pending" && !shownError ? (
        <p role="status" className="text-aux text-muted-foreground">
          {t("submission.pending")}
        </p>
      ) : null}

      {shownError ? (
        <ErrorEventView code={shownError} presentation="block" onAction={lookupAction} />
      ) : null}
    </section>
  );
}
