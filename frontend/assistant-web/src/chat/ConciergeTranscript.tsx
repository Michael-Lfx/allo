import type { Message } from "../assistant-api/decode";
import { ConciergeGroup } from "./ConciergeGroup";

export function ConciergeTranscript({messages}:{messages:Message[]}) {
  return <div className="transcript">
    {messages.map(message=><ConciergeGroup key={message.messageId} message={message}/>)}
  </div>;
}
