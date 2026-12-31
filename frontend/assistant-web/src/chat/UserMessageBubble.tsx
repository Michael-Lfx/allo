import { CircleAlert, CircleHelp, CircleSlash } from "@flowy/design-system";
import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { ChatBubble } from "./ChatBubble";
import { QuotedReply } from "./reply/QuotedReply";
import { SentComment } from "./reply/SentComment";
import { cn } from "@flowy/design-system";

import type { ComponentProps } from "react";
type ChatMessage = {
  messageId: string;
  inputState?: "failed" | "unknown" | "cancelled" | "queued" | "submitted" | "accepted" | "consumed";
};

/**
 * A guardian message with its delivery state: the files sent with it above
 * its text bubble, outside it, then the elements it picked on screen, each a
 * card that holds its picture, then the bubble. The message breathes while
 * the agent has not taken the input in; one that never arrived shows a
 * border, an icon and a title. A screen-reader status line follows it.
 * `own` is false for another person's message, which reads as received and
 * lines up on the start side.
 */
export function UserMessageBubble({
  msg,
  arrival,
  quote,
  comments = [],
  text,
  own,
  className,
  badge,
  bubbleRef,
}: {
  msg: ChatMessage;
  arrival?: number;
  quote?: ComponentProps<typeof QuotedReply>["part"];
  comments?: ComponentProps<typeof SentComment>["part"][];
  text: string;
  own: boolean;
  /** Width and alignment for the whole message, its files and its bubble. */
  className?: string;
  /** The bubble's element, as Ask Rome marks it for quoting. */
  bubbleRef?: (element: HTMLDivElement | null) => void;
  /** Sits on the bubble's corner, as a reaction does, or for files sent alone on the first file's corner. Pass it, null included, to keep it there. */
  badge?: ReactNode;
}) {
  const { t } = useTranslation("chat");
  const undelivered =
    msg.inputState === "failed" || msg.inputState === "unknown" || msg.inputState === "cancelled";
  const pending =
    msg.inputState === "queued" || msg.inputState === "submitted" || msg.inputState === "accepted";
  // PA binds attachments to message IDs in OutputsPanel. Text is always literal.
  const body = text;
  const hasBubble = Boolean(body) || quote !== undefined || comments.length > 0;
  const statusLabel =
    msg.inputState && msg.inputState !== "consumed" ? t(`inputState.${msg.inputState}`) : undefined;
  const stateIcon =
    msg.inputState === "failed" ? (
      <CircleAlert className="mt-1 size-4 shrink-0 text-destructive" aria-hidden="true" />
    ) : msg.inputState === "unknown" ? (
      <CircleHelp className="mt-1 size-4 shrink-0 text-warning" aria-hidden="true" />
    ) : msg.inputState === "cancelled" ? (
      <CircleSlash className="mt-1 size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
    ) : null;
  return (
    <>
      <div
        data-user-message
        className={cn(
          "flex min-w-0 max-w-full flex-col gap-1",
          own ? "items-end" : "items-start",
          // A pending message is the normal one, breathing until the agent
          // takes the input in (see `.rome-bubble-pending` in globals.css).
          pending && "rome-bubble-pending",
          className,
        )}
        title={statusLabel}
        aria-busy={pending || undefined}
      >
        {hasBubble ? (
          // A delivered or pending message is the primary bubble. One that
          // never reached the agent drops to the muted bubble, so its state
          // border and icon read.
          <ChatBubble
            ref={bubbleRef}
            data-arrival={arrival}
            tone={undelivered ? "muted" : own ? "sent" : "received"}
            className={cn(
              "transition-colors motion-reduce:transition-none",
              // The badge is placed against the bubble, and takes no room of its own.
              badge !== undefined && "relative",
              undelivered && "flex items-start gap-2",
              msg.inputState === "cancelled" && "border-dashed border-border bg-transparent",
              msg.inputState === "failed" && "border-destructive/50",
              msg.inputState === "unknown" && "border-warning/50",
            )}
          >
            {stateIcon}
            <div className="min-w-0">
              {quote ? <QuotedReply part={quote} from={msg.messageId} /> : null}
              {comments.map((comment, index) => (
                <SentComment key={index} part={comment} />
              ))}
              {body ? (
                <div className="min-w-0 whitespace-pre-wrap text-base leading-7">{body}</div>
              ) : null}
            </div>
            {badge}
          </ChatBubble>
        ) : null}
      </div>
      <span className="sr-only" role="status">
        {statusLabel}
      </span>
    </>
  );
}
