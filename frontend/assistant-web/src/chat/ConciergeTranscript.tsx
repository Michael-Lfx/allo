import { useBubbleArrivals } from "./use-bubble-arrivals";
import { Fragment, useContext, useEffect, useRef, useState } from "react";
import { ConciergeTimeSeparator } from "./ConciergeTimeSeparator";

import { useTranslation } from "react-i18next";
import { ReplyContext, type Quote } from "./reply/context";
import type { Message } from "../assistant-api/decode";
import { AgentEntry, ConciergeGroup } from "./ConciergeGroup";

// Rome groups nearby messages from one sender and longer runs replying
// to the same message. Keep the individual PA message anchors intact.
function groupMessages(messages: Message[]) {
  const groups: Message[][] = [];
  for (const message of messages) {
    const group = groups.at(-1);
    const previous = group?.at(-1);
    if (group && previous && previous.origin === message.origin) {
      const at = new Date(message.createdAt);
      const before = new Date(previous.createdAt);
      const gap = at.getTime() - before.getTime();
      const sameReply = message.origin === "main" && message.replyTo && message.replyTo === previous.replyTo;
      if (at.toDateString() === before.toDateString() && gap < 3_600_000 && (gap < 300_000 || sameReply)) {
        group.push(message);
        continue;
      }
    }
    groups.push([message]);
  }
  return groups;
}

export function ConciergeTranscript({ messages, previews = [], firstUnread }: {
  firstUnread?: string;
  messages: Message[];
  previews?: { messageId: string; text: string }[];
}) {
  const { t } = useTranslation();
  const reply = useContext(ReplyContext);
  const root = useRef<HTMLDivElement>(null);
  const [selection, setSelection] = useState<Quote | null>(null);
  useEffect(() => {
    function update() {
      const range = window.getSelection();
      const node = range?.anchorNode;
      const bubble = node?.parentElement?.closest<HTMLElement>("[data-chat-bubble]");
      const id = bubble?.closest<HTMLElement>("[data-chat-card-message]")?.dataset.chatCardMessage;
      const text = range?.toString().trim();
      setSelection(range && id && text && bubble && root.current?.contains(bubble) && bubble.contains(range.focusNode)
        ? { messageId: id, text } : null);
    }
    document.addEventListener("selectionchange", update);
    return () => document.removeEventListener("selectionchange", update);
  }, []);
  const groups = groupMessages(messages);
  const history = new Map(messages.map(message => [message.messageId, message]));
  const ids = messages.map(message => message.messageId);
  const saved = new Set(ids);
  const arrival = useBubbleArrivals(ids, previews);
  return (
    <div className="flex-1 px-3 pt-4 @lg/chat:px-6">
      <div
        ref={root}
        data-chat-transcript
        data-concierge-transcript
        className="@container mx-auto flex max-w-5xl flex-col gap-4 pb-4"
      >
        {groups.map((group, index) => (
          <Fragment key={group[0].messageId}>
            <ConciergeTimeSeparator at={group[0].createdAt} previous={groups[index - 1]?.at(-1)?.createdAt} />
            <div data-concierge-group={group[0].origin} className="flex min-w-0 flex-col gap-2">
              {group.map(message => (
                <Fragment key={message.messageId}>
                  {firstUnread === message.messageId && (
                    <div data-unread-divider className="flex items-center gap-2 text-aux text-muted-foreground">
                      <hr className="flex-1 border-border" />{t("chat:unread.divider")}<hr className="flex-1 border-border" />
                    </div>
                  )}
                  <ConciergeGroup
                    message={message}
                    source={message.replyTo ? history.get(message.replyTo) : undefined}
                    ask={selection?.messageId === message.messageId && reply ? (
                      <button type="button" className="sticky bottom-2 z-10 self-center rounded-full border border-border bg-surface px-3 py-1 text-ui shadow-4"
                        onMouseDown={event => event.preventDefault()}
                        onClick={() => {
                          reply.select(selection);
                          window.getSelection()?.removeAllRanges();
                          root.current?.closest(".chat-panel")?.querySelector<HTMLTextAreaElement>(".composer textarea")?.focus();
                        }}>{t("chat:reply.ask")}</button>
                    ) : null}
                    arrival={arrival(message.messageId)["data-arrival"]}
                  />
                </Fragment>
              ))}
            </div>
          </Fragment>
        ))}
        {previews.map(item => item.text && !saved.has(item.messageId) && (
          <AgentEntry key={item.messageId} messageId={item.messageId} text={item.text} streaming />
        ))}
      </div>
    </div>
  );
}
