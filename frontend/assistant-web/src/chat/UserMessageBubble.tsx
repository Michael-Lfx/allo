import { ChatBubble } from "./ChatBubble";

// PA keeps the exact submitted text and renders linked outputs separately.
export function UserMessageBubble({ text, arrival }: { text: string; arrival?: number }) {
  return (
    <div data-user-message className="flex min-w-0 max-w-full flex-col gap-1 items-end">
      <ChatBubble tone="sent" data-arrival={arrival} className="transition-colors motion-reduce:transition-none">
        <div className="min-w-0 whitespace-pre-wrap text-base leading-7">{text}</div>
      </ChatBubble>
    </div>
  );
}
