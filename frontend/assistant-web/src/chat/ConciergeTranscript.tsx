import type { Message } from "../assistant-api/decode";
import { AgentEntry, ConciergeGroup } from "./ConciergeGroup";

export function ConciergeTranscript({ messages, previews = [] }: {
  messages: Message[];
  previews?: { messageId: string; text: string }[];
}) {
  return (
    <div className="flex-1 px-3 pt-4 md:px-6">
      <div
        data-chat-transcript
        data-concierge-transcript
        className="@container mx-auto flex max-w-5xl flex-col gap-4 pb-4"
      >
        {messages.map(message => <ConciergeGroup key={message.messageId} message={message}/>)}
        {previews.map(item => <AgentEntry key={item.messageId} text={item.text}/>)}
      </div>
    </div>
  );
}
