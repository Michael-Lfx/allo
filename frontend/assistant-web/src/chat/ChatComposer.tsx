import {composerHints, COMPOSER_HINT_KEYS, pickComposerHint} from "./composer/composer-hints";
import {useCoarsePointer} from "../hooks/use-coarse-pointer";
import {useMemo,useRef} from "react";
import {useTaskList} from "../tasks/TaskListPane";
import { useReplyDraft } from "./reply/reply-draft";
import { ChatEdgeBlur } from "./ChatEdgeBlur";
import { useEffect, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { Button, CircleAlert, cn } from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";
import type { InputQueue } from "../assistant-api/inputs";
import type { Transcript } from "../assistant-api/transcript";
import { ConciergeQuickBar } from "./ConciergeQuickBar";
import { ConciergeComposer } from "./ConciergeComposer";
import { ErrorEventView } from "./ErrorEventView";
import { PendingUploadsList } from "../files/PendingUploadsList";
import { DropOverlay } from "../files/DropOverlay";
import { useFileDropArea } from "../files/use-file-drop-area";
import { actions, bindTask } from "../assistant-api/task";

type ChatComposerProps = {
  app: SessionController;
  chat: Transcript;
  queue: InputQueue;
};

export function ChatComposer(props: ChatComposerProps) {
  // Never let a previous target’s draft or IME state render under a new task.
  return <TargetComposer key={props.chat.taskId === null ? "main" : "task:" + props.chat.taskId} {...props} />;
}

function TargetComposer({ app, chat, queue }: ChatComposerProps) {
  const { t } = useTranslation();
  const { taskId } = chat;
  const tasks=useTaskList(taskId===null?app.view.snapshot?.mainChatId??null:null,app);
  const taskTrigger=useRef<HTMLButtonElement>(null);
  const wasOpen=useRef(false);
  useEffect(()=>{
    const restore=wasOpen.current && !tasks.sheetOpen;
    wasOpen.current=tasks.sheetOpen;
    if(!restore)return;
    const frame=requestAnimationFrame(()=>taskTrigger.current?.focus({preventScroll:true}));
    return ()=>cancelAnimationFrame(frame);
  },[tasks.sheetOpen]);
  const reply = useReplyDraft();
  const attempt = useSyncExternalStore(queue.subscribe, () => queue.get(taskId));
  const [text, setText] = useState(() => app.drafts.get(taskId) ?? "");
  const task = app.view.snapshot?.tasks.find((row) => row.taskId === taskId);
  const busy = attempt?.status === "pending" || attempt?.status === "unknown";
  const files = app.files!;
  useSyncExternalStore(files.subscribe, () => files.view);

  useEffect(() => {
    if (taskId !== null) void app.loadFeatures(taskId);
    return () => {
      if (files.dropTarget === taskId) files.dropTarget = undefined;
    };
  }, [app, files, taskId]);

  const textState = app.features(taskId)?.text.state;
  const upload = app.features(taskId)?.upload.state === "available";
  const uploadIds = files.pending(taskId).map((file) => file.uploadId);
  const ready = files.ready(taskId, uploadIds) && (!uploadIds.length || upload);
  const hidden =
    taskId !== null &&
    (!task || !actions(task).includes("message") || queue.answered(bindTask(task, "message")));
  const textDisabled = hidden || textState !== "available";
  const hasReply = !!reply?.target || !!reply?.comments?.length;
  const disabled = textDisabled || !ready || hasReply;
  const drop = useFileDropArea(files, taskId, !busy && !textDisabled && upload);

  function edit(value: string) {
    if (value) app.drafts.set(taskId, value);
    else app.drafts.delete(taskId);
    setText(value);
  }

  useEffect(() => {
    if (attempt?.status !== "accepted") return;
    if (attempt.intent.kind === "message") setText(app.drafts.get(taskId) ?? "");
    void chat.refresh();
  }, [attempt, app, taskId, chat, files]);

  const coarsePointer=useCoarsePointer();
  const {t:chatText}=useTranslation("chat");
  const messageCount=chat.view.messages.length;
  const hint=useMemo(()=>{
    const draft=taskId===null && !messageCount;
    const available=composerHints({draft,textOnly:!upload,projectSelector:false,coarsePointer});
    // PA does not offer project, agent, skill or concurrent send suggestions.
    return draft ? "default" : pickComposerHint(available.filter(key=>key==="newline" || key==="attach"),null);
  },[taskId,messageCount,upload,coarsePointer]);
  const placeholder = textDisabled
    ? `${t("text")} · ${t(textState === "denied" ? "pa.feature.denied" : "pa.feature.checking")}`
    : chatText(COMPOSER_HINT_KEYS[hint]);
  const tray = (
    <>
      {!upload && uploadIds.length > 0 && files.view.selectionError?.target !== taskId && (
        <p role="alert" className="mb-1 px-1 text-ui text-destructive">
          {t("files.UNAVAILABLE")}
        </p>
      )}
      <PendingUploadsList files={files} target={taskId} busy={busy} />
    </>
  );
  const padding =
    taskId === null
      ? "pb-[calc(var(--rome-safe-area-bottom)+0.5rem)]"
      : "pb-[calc(var(--rome-safe-area-bottom)+1rem)] md:pb-[calc(var(--rome-safe-area-bottom)+1.5rem)]";
  const isFailureBanner =
    attempt?.status === "unknown" ||
    attempt?.status === "notAccepted" ||
    attempt?.status === "conflict";

  return (
    <div
      data-chat-floor
      className={
        "pointer-events-none sticky bottom-0 z-10 shrink-0 px-3 @lg/chat:px-6 max-md:pointer-events-auto max-md:bg-chat-canvas " +
        padding
      }
    >
      <ChatEdgeBlur edge="bottom" />
      <div
        className="compose-area group/composer pointer-events-auto relative mx-auto max-w-5xl"
        {...drop.handlers}
      >
        {drop.over && <DropOverlay />}
        {hidden && tray}
        {attempt &&
          (isFailureBanner ? (
            <div
              role={attempt.status === "unknown" ? "status" : "alert"}
              data-submission-status={attempt.status}
              className={cn(
                "mb-2 flex w-full flex-wrap items-center gap-2 rounded-12 border border-border bg-surface/95 px-3 text-ui text-foreground shadow-1 backdrop-blur-md supports-[backdrop-filter]:bg-surface/85",
                attempt.status === "unknown" ? "py-1.5 @max-[21rem]/chat:px-1 @max-[21rem]/chat:gap-1" : "py-2",
              )}
            >
              <CircleAlert
                aria-hidden
                className={cn(
                  "size-4 shrink-0",
                  attempt.status === "unknown" ? "text-warning-fg @max-[21rem]/chat:hidden" : "text-destructive",
                )}
              />
              <span className="min-w-0 flex-1 break-words">
                {t("submission." + attempt.status)}
                {attempt.error && <ErrorEventView code={attempt.error} />}
              </span>
              {attempt.status === "unknown" && (
                <Button
                  type="button"
                  variant="outline"
                  size="xs"
                  className="ml-auto shrink-0"
                  onClick={() => void queue.lookup(taskId)}
                >
                  {t("lookup")}
                </Button>
              )}
            </div>
          ) : (
            <div
              role="status"
              data-submission-status={attempt.status}
              className="mb-2 flex flex-wrap items-center justify-center gap-x-1 gap-y-0.5 px-1 text-center text-ui text-muted-foreground"
            >
              <span>{t("submission." + attempt.status)}</span>
              {attempt.error && <ErrorEventView code={attempt.error} />}
              {attempt.receipt?.links.map((link) => {
                const current = app.view.snapshot?.tasks.find((row) => row.taskId === link.taskId);
                return (
                  <span key={link.taskId}>
                    {" · "}
                    {current?.title ?? link.taskId} v{link.revision}
                    {BigInt(current?.received ?? link.received) < BigInt(link.revision) &&
                      " · " + t("awaitReceipt")}
                  </span>
                );
              })}
            </div>
          ))}
        {!hidden && (
          <ConciergeComposer
            mentions={[
              ...(app.view.snapshot?.tasks ?? []).map(row => ({
                group: t("chat:picker.task"), label: row.title, value: row.title,
              })),
              ...(files.view.items ?? []).filter(item => item.kind === "output" || item.ref.state === "accepted")
                .map(item => ({ group: t("chat:picker.file"), label: item.ref.name, value: item.ref.name })),
            ]}
            text={text}
            busy={busy}
            disabled={disabled}
            fieldDisabled={textDisabled}
            placeholder={placeholder}
            task={taskId !== null}
            attached={uploadIds.length > 0}
            pick={upload ? (source) => void files.pick(taskId, source) : undefined}
            edit={edit}
            send={() => {
              if (busy || disabled || (!text.trim() && !uploadIds.length)) return;
              void queue.submit(
                task
                  ? { ...bindTask(task, "message", text), uploadIds }
                  : {
                      kind: "message",
                      text,
                      taskId: null,
                      expectedRevision: null,
                      uploadIds,
                      waitId: null,
                    },
              );
            }}
          >
            {hasReply && <p role="status" className="text-aux text-muted-foreground">{t("chat:reply.unavailable")}</p>}
            {tray}
          </ConciergeComposer>
        )}
        {taskId === null && <ConciergeQuickBar taskTrigger={taskTrigger} chat={chat} app={app} onOpenTasks={app.view.snapshot?.mainChatId?tasks.open:undefined} />}
        {tasks.sheet}
      </div>
    </div>
  );
}
