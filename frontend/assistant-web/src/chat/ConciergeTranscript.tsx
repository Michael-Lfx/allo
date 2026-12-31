import { LiveTurnActivity } from "./LiveTurnActivity";
import { useGroupDrawings } from "./reply/reply-drawing";
import { useBubbleArrivals } from "./use-bubble-arrivals";
import { Fragment, useState } from "react";
import { ConciergeTimeSeparator } from "./ConciergeTimeSeparator";

import { ConciergeUnreadDivider } from "./ConciergeUnreadDivider";
import { AskRomeSelection } from "./reply/AskRomeSelection";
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
  const [root, setRoot] = useState<HTMLDivElement | null>(null);
  const groups = groupMessages(messages);
  const drawings = useGroupDrawings(groups.map(group => ({
    kind: "group",
    key: group[0].messageId,
    sender: group[0].origin === "main" ? "agent" : group[0].origin,
    entries: group.map(({messageId, replyTo}) => ({message: {id: messageId, replyTo}})),
  })));
  const finalBubble = new Map<string, string>();
  for (const message of messages) {
    if (message.turnId && message.text && (message.origin === "main" || message.origin === "work")) {
      finalBubble.set(message.turnId, message.messageId);
    }
  }
  const history = new Map(messages.map(message => [message.messageId, message]));
  const ids = messages.map(message => message.messageId);
  const saved = new Set(ids);
  const arrival = useBubbleArrivals(ids, previews);
  return (
    <div className="flex-1 px-3 pt-4 @lg/chat:px-6">
      <div
        ref={setRoot}
        data-chat-transcript
        data-concierge-transcript
        className="@container mx-auto flex max-w-5xl flex-col gap-4 pb-4"
      >
        <AskRomeSelection root={root} />
        {groups.map((group, index) => (
          <Fragment key={group[0].messageId}>
            <ConciergeTimeSeparator at={group[0].createdAt} previous={groups[index - 1]?.at(-1)?.createdAt} />
            <div data-concierge-group={group[0].origin} className="flex min-w-0 flex-col gap-2">
              {group.map(message => (
                <Fragment key={message.messageId}>
                  {firstUnread === message.messageId && <ConciergeUnreadDivider />}
                  <ConciergeGroup
                    drawing={drawings.get(group[0].messageId)?.get(message.messageId)}
                    message={message}
                    feedbackTurnId={message.turnId && finalBubble.get(message.turnId) === message.messageId
                      ? message.turnId : undefined}
                    source={message.replyTo ? history.get(message.replyTo) : undefined}
                    arrival={arrival(message.messageId)["data-arrival"]}
                  />
                </Fragment>
              ))}
            </div>
          </Fragment>
        ))}
        {previews.map(item => !saved.has(item.messageId) && (item.text ?
          <AgentEntry key={item.messageId} messageId={item.messageId} text={item.text} streaming />
        : <LiveTurnActivity key={item.messageId} snapshot={null} hasText={false} />
        ))}
      </div>
    </div>
  );
}
