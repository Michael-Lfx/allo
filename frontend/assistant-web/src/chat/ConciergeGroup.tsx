import type { ReplyDrawing } from "./reply/reply-drawing";
import { OpenTrace, TraceTrigger } from "./TraceTrigger";
import { memo, useContext } from "react";
import { useReplyDraft } from "./reply/reply-draft";
import { QuoteScope } from "./reply/QuoteScope";
import { useTranslation } from "react-i18next";
import { cn } from "@flowy/design-system";
import { QuotedReply } from "./reply/QuotedReply";
import { OutputsPanel } from "../files/OutputsPanel";
import { TextBlock } from "./entries/TextBlock";
import { parseMessageEntries } from "./entries/parse-entries";
import type { Message } from "../assistant-api/decode";
import { UserMessageBubble } from "./UserMessageBubble";
import { ChatBubble } from "./ChatBubble";
import { ConciergeBubble } from "./ConciergeBubble";

const GUARDIAN_BUBBLE_GAP = "mt-4";

export function AgentEntry({
  text, messageId, createdAt, arrival, feedbackTurnId, streaming = !messageId,
}: {
  streaming?: boolean;
  feedbackTurnId?: string;
  arrival?: number;
  text: string;
  messageId?: string;
  createdAt?: string;
}) {
  return (
    <ConciergeBubble side="start" feedbackTurnId={feedbackTurnId} anchorId={streaming ? undefined : messageId} createdAt={streaming ? undefined : createdAt} copyText={text}>
      <ChatBubble tone="received" data-arrival={arrival} data-concierge-bubble data-chat-streaming={streaming || undefined}>
        <TextBlock content={text} disclosureStateKey={messageId} complete={!streaming} />
      </ChatBubble>
    </ConciergeBubble>
  );
}

export const ConciergeGroup = memo(function ConciergeGroup({ message, arrival, source, feedbackTurnId, drawing }: { drawing?: ReplyDrawing; message: Message; arrival?: number; source?: Message; feedbackTurnId?: string }) {
  const { t } = useTranslation();
  const openTrace = useContext(OpenTrace);
  const sessionId = useReplyDraft()?.sessionId;
  const sent = message.origin === "user";
  const side = sent ? "items-end" : "items-start";
  return (
    <div
      className={cn("message flex flex-col gap-2 [&_[data-chat-card]]:mb-0", side)}
      data-chat-card-message={message.messageId}
      data-reply-join={drawing?.join}
      data-origin={message.origin}
    >
      <span className={sent || message.origin === "main" ? "sr-only" : "text-aux text-muted-foreground"}>
        {t("origin." + message.origin)}
      </span>
      <div className={cn("flex w-full flex-col gap-2 empty:hidden", side)}>
        {!sent && message.turnId && openTrace && <TraceTrigger key={message.turnId} messageId={message.messageId}
          sessionId={sessionId ?? ""} turnId={message.turnId} onOpen={openTrace} />}
        {message.replyTo && drawing?.quote !== false && (source ? (
          <QuotedReply from={message.messageId} part={{
            messageId: source.messageId,
            text: source.text || t("origin." + source.origin),
            author: source.origin === "user" ? "guardian" : "agent",
          }} />
        ) : <button type="button" disabled>{t("missingSource")}</button>)}
        {message.text && <QuoteScope source={sessionId ? {
          sessionId, messageId: message.messageId, text: message.text, author: sent ? "guardian" : "agent",
        } : null}>
        {sent ? (
          <ConciergeBubble side="end" anchorId={message.messageId} createdAt={message.createdAt} copyText={message.text} className={GUARDIAN_BUBBLE_GAP}>
            <UserMessageBubble msg={message} own text={message.text} arrival={arrival} />
          </ConciergeBubble>
        ) : (
          <AgentEntry feedbackTurnId={feedbackTurnId} arrival={arrival} text={parseMessageEntries(message)[0].content} messageId={message.messageId} createdAt={message.createdAt}/>
        )}
        </QuoteScope>}
        <OutputsPanel message={message}/>
      </div>
    </div>
  );
});
