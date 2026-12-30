import { memo } from "react";
import { useTranslation } from "react-i18next";
import { cn } from "@flowy/design-system";
import { OutputsPanel } from "../files/OutputsPanel";
import { Markdown } from "@flowy/design-system/markdown";
import type { Message } from "../assistant-api/decode";
import { UserMessageBubble } from "./UserMessageBubble";
import { ChatBubble } from "./ChatBubble";
import { ConciergeBubble } from "./ConciergeBubble";

const GUARDIAN_BUBBLE_GAP = "mt-4";

export function AgentEntry({ text, messageId, createdAt }: { text: string; messageId?: string; createdAt?: string }) {
  return (
    <ConciergeBubble side="start" anchorId={messageId} createdAt={createdAt} copyText={text}>
      <ChatBubble tone="received" data-concierge-bubble>
        <Markdown className="min-w-0 text-foreground" compact={false} preserveSoftBreaks
          complete={messageId !== undefined} inert controls={false}>
          {text}
        </Markdown>
      </ChatBubble>
    </ConciergeBubble>
  );
}

export const ConciergeGroup = memo(function ConciergeGroup({ message }: { message: Message }) {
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
        {message.text && (sent ? (
          <ConciergeBubble side="end" anchorId={message.messageId} createdAt={message.createdAt} copyText={message.text} className={GUARDIAN_BUBBLE_GAP}>
            <UserMessageBubble text={message.text}/>
          </ConciergeBubble>
        ) : (
          <AgentEntry text={message.text} messageId={message.messageId} createdAt={message.createdAt}/>
        ))}
        <OutputsPanel message={message}/>
      </div>
    </div>
  );
});
