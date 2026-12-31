import { TraceDrawer } from "./trace/TraceDrawer";
import { memo, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { cn } from "@flowy/design-system";
import { HOLD_STICK_EVENT } from "./use-stick-to-bottom";
import { OutputsPanel } from "../files/OutputsPanel";
import { ChatMarkdown } from "./ChatMarkdown";
import type { Message } from "../assistant-api/decode";
import { UserMessageBubble } from "./UserMessageBubble";
import { ChatBubble } from "./ChatBubble";
import { ConciergeBubble } from "./ConciergeBubble";

const GUARDIAN_BUBBLE_GAP = "mt-4";

export function AgentEntry({
  text, messageId, createdAt, arrival, streaming = !messageId,
}: {
  streaming?: boolean;
  arrival?: number;
  text: string;
  messageId?: string;
  createdAt?: string;
}) {
  return (
    <ConciergeBubble side="start" anchorId={streaming ? undefined : messageId} createdAt={streaming ? undefined : createdAt} copyText={text}>
      <ChatBubble tone="received" data-arrival={arrival} data-concierge-bubble data-chat-streaming={streaming || undefined}>
        <ChatMarkdown text={text} messageId={messageId} complete={!streaming} />
      </ChatBubble>
    </ConciergeBubble>
  );
}

export const ConciergeGroup = memo(function ConciergeGroup({ message, arrival, source, ask }: { message: Message; arrival?: number; source?: Message; ask?: ReactNode }) {
  const { t } = useTranslation();
  const sent = message.origin === "user";
  const side = sent ? "items-end" : "items-start";
  return (
    <div
      className={cn("message flex flex-col gap-2 [&_[data-chat-card]]:mb-0", side)}
      data-chat-card-message={message.messageId}
      data-origin={message.origin}
    >
      <span className={sent || message.origin === "main" ? "sr-only" : "text-aux text-muted-foreground"}>
        {t("origin." + message.origin)}
      </span>
      <div className={cn("flex w-full flex-col gap-2 empty:hidden", side)}>
        {message.replyTo && (
          <button type="button" data-quoted-reply disabled={!source}
            className="max-w-[85%] truncate rounded-8 border-l-2 border-border-strong bg-muted px-3 py-1 text-left text-aux text-muted-foreground hover:text-foreground"
            onClick={event => {
              const scope = event.currentTarget.closest("[data-chat-transcript]");
              const target = Array.from(scope?.querySelectorAll<HTMLElement>("[data-chat-card-message]") ?? [])
                .find(node => node.dataset.chatCardMessage === source?.messageId);
              if (!target) return;
              target.dispatchEvent(new CustomEvent(HOLD_STICK_EVENT, { bubbles: true }));
              target.tabIndex = -1;
              target.focus({ preventScroll: true });
              target.scrollIntoView({ block: "center" });
            }}>
            {source ? source.text || t("origin." + source.origin) : t("missingSource")}
          </button>
        )}
        {message.text && (sent ? (
          <ConciergeBubble side="end" anchorId={message.messageId} createdAt={message.createdAt} copyText={message.text} className={GUARDIAN_BUBBLE_GAP}>
            <UserMessageBubble text={message.text} arrival={arrival} />
          </ConciergeBubble>
        ) : (
          <AgentEntry arrival={arrival} text={message.text} messageId={message.messageId} createdAt={message.createdAt}/>
        ))}
        {ask}
        {!sent && message.turnId && <TraceDrawer key={message.turnId} turnId={message.turnId} />}
        <OutputsPanel message={message}/>
      </div>
    </div>
  );
});
