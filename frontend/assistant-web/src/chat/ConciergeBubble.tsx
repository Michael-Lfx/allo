import { usePinnedMessages } from "./pin/pinned-messages";
import type { ReplySource } from "./reply/reply-source";
import { memo, useState, type MouseEvent, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { cn, Ellipsis, IconButton } from "@flowy/design-system";
import { useMediaQuery } from "../hooks/use-media-query";
import { ConciergeMessageMeta } from "./ConciergeMessageMeta";

/** Devices that cannot hover, where a tap on the bubble opens its details. */
const NO_HOVER_QUERY = "(hover: none)";

// The look of the details toggle a keyboard reveals on touch devices.
const HOVER_CHIP =
  "rounded-full border border-border bg-surface/95 text-muted-foreground shadow-10 hover:text-foreground";

// A tap on any of these belongs to the thing tapped, not to the bubble.
const INTERACTIVE =
  "a,button,input,textarea,select,summary,label,[role=button],[role=link],[data-rmiz]";

// Every bubble shrinks to its content up to this share of the column, so even
// the widest leaves a gap on the other side that tells whose it is.
const BUBBLE_MAX_WIDTH = "max-w-[90%]";

export const ConciergeBubble = memo(function ConciergeBubble({
  side, copyText, createdAt, anchorId, feedbackTurnId, className, children,
}: {
  side: "start" | "end";
  copyText?: string;
  createdAt?: string;
  anchorId?: string;
  feedbackTurnId?: string;
  className?: string;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const sessionId = usePinnedMessages()?.chatId;
  const reply: ReplySource | null = sessionId && anchorId && copyText ? {
    sessionId, messageId: anchorId, text: copyText, author: side === "end" ? "guardian" : "agent",
  } : null;
  const feedbackTurn = sessionId && feedbackTurnId ? { sessionId, turnId: feedbackTurnId } : null;
  const touch = useMediaQuery(NO_HOVER_QUERY);
  const [open, setOpen] = useState(false);

  const onTap = (event: MouseEvent<HTMLElement>) => {
    if (!touch) return;
    if ((event.target as Element).closest(INTERACTIVE)) return;
    if (window.getSelection()?.isCollapsed === false) return;
    setOpen((current) => !current);
  };

  return (
    <div
      // Every bubble, a message's later ones included.
      data-concierge-bubble-part
      data-timeline-anchor={anchorId}
      data-message-part={anchorId}
      className={cn(
        "flex min-w-0 flex-col",
        BUBBLE_MAX_WIDTH,
        side === "end" ? "items-end" : "items-start",
        className,
      )}
    >
      <div
        data-bubble-box
        className={cn(
          "group/bubble relative flex min-w-0 max-w-full",
          side === "end" && "justify-end",
          touch && "[-webkit-tap-highlight-color:transparent]",
        )}
        onClick={onTap}
      >
        {children}
        {!createdAt || !copyText ? null : touch ? (
          // Not drawn: anchored inside the bubble so its 44px box cannot
          // widen the transcript.
          <div
            className={cn(
              "pointer-events-none absolute top-[min(50%,1.25rem)] -translate-y-1/2",
              side === "start" ? "left-0" : "right-0",
            )}
          >
            <IconButton
              size="sm"
              label={t("message.details")}
              icon={<Ellipsis />}
              aria-expanded={open}
              onClick={() => setOpen((current) => !current)}
              className={cn(HOVER_CHIP, "pointer-events-none opacity-0 focus-visible:opacity-100")}
            />
          </div>
        ) : (
          <div
            data-bubble-toolbar
            className={cn(
              "absolute bottom-full flex w-max translate-y-2 items-center rounded-8 border border-border bg-surface shadow-4",
              side === "start" ? "left-0" : "right-0",
              "pointer-events-none opacity-0 transition-opacity group-focus-within/bubble:pointer-events-auto group-focus-within/bubble:opacity-100 group-hover/bubble:pointer-events-auto group-hover/bubble:opacity-100 has-data-[state=open]:pointer-events-auto has-data-[state=open]:opacity-100 motion-reduce:transition-none",
            )}
          >
            <ConciergeMessageMeta feedbackTurn={feedbackTurn} reply={reply}
              size="xs"
              copyText={copyText}
              createdAt={createdAt}
            />
          </div>
        )}
      </div>
      {touch && open && createdAt && copyText ? (
        <div className="mt-1">
          <ConciergeMessageMeta feedbackTurn={feedbackTurn} reply={reply}
            copyText={copyText}
            createdAt={createdAt}
          />
        </div>
      ) : null}
    </div>
  );
});
