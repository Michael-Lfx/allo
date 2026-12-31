import type { Message } from "../../assistant-api/decode";
type TranscriptPart = { type: "text"; content: string };

// The PA public message field is literal text, even if it resembles JSON.
export function parseEntries(content: string): TranscriptPart[] {
  return [{ type: "text", content }];
}

/**
 * The parts of one message that are drawn. A provider failure card says why
 * the turn did not run and what to do, so it takes the place of the error
 * written beside it, which only older clients draw.
 */
export function withoutExplainedErrors<T extends { type: string }>(parts: T[]): T[] {
  return parts.some((part) => part.type === "provider_failure")
    ? parts.filter((part) => part.type !== "error")
    : parts;
}

// Release message content with its owning PA snapshot on account changes.
const cache = new WeakMap<object, { content: string; blocks: TranscriptPart[] }>();

export function parseMessageEntries(message: Pick<Message, "messageId" | "text">): TranscriptPart[] {
  const msg = { id: message, content: message.text };
  const hit = cache.get(msg.id);
  if (hit && hit.content === msg.content) return hit.blocks;
  const blocks = parseEntries(msg.content);
  cache.set(msg.id, { content: msg.content, blocks });
  return blocks;
}
