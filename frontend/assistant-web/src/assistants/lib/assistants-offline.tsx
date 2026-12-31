import { useState, type ReactNode } from "react";
import { Button, Input } from "@flowy/design-system";
import { ChatMarkdown } from "../../chat/ChatMarkdown";
import { ApiError } from "../../lib/fetch-json";

export type AssistantKind = "dot" | "muse" | "rome" | (string & {});

export interface Assistant {
  agentId: string;
  name: string;
  kind: AssistantKind;
  account: string;
  sameAccount: boolean;
  lastMessageAt: number | null;
}

export interface MessageSender {
  id: string | null;
  name: string | null;
}

export interface MessageChatInfo {
  id: string;
  name: string | null;
  kind: "dm" | "group" | "topic" | null;
}

export interface MessageAttachment {
  type: "image" | "video" | "audio" | "document" | "sticker" | "location" | "contact";
  mimeType?: string;
  fileName?: string;
  caption?: string;
}

export interface Message {
  source: string;
  timestamp: number;
  body: string | null;
  direction: "inbound" | "outbound";
  ref: string;
  sender?: MessageSender;
  conversation?: MessageChatInfo;
  attachments?: MessageAttachment[];
}

export interface TimelinePage {
  entries: Message[];
  nextCursor: string | null;
}

export const ASSISTANT_PARAM = "assistant";

export async function listAssistants(_signal?: AbortSignal): Promise<Assistant[]> {
  return [];
}

export async function readAssistantMessages(
  _agentId: string,
  _cursor: string | null,
  _signal?: AbortSignal,
): Promise<TimelinePage> {
  return { entries: [], nextCursor: null };
}

export async function sendToAssistant(_agentId: string, _text: string): Promise<void> {
  throw new ApiError(501, "Assistant messaging unavailable offline", "UNAVAILABLE");
}

export function Markdown({ children }: { children: string }) {
  return <ChatMarkdown text={children} complete />;
}

export function MessageRow({
  avatar,
  name,
  subtitle,
  children,
}: {
  avatar: ReactNode;
  name: string;
  subtitle?: ReactNode;
  children: ReactNode;
}) {
  return (
    <div className="mb-4 flex items-start gap-3">
      {avatar}
      <div className="min-w-0 flex-1 space-y-1">
        <div className="flex items-baseline gap-2">
          <span className="truncate text-ui font-medium text-foreground">{name}</span>
          {subtitle}
        </div>
        {children}
      </div>
    </div>
  );
}

export function AssistantTextComposer({
  placeholder,
  streamError,
  boxClassName,
  onSend,
}: {
  textOnly?: boolean;
  lockAgentMention?: boolean;
  placeholder?: string;
  streamError?: string | null;
  boxClassName?: string;
  onSend: (snapshot: { text: string }) => Promise<void>;
}) {
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);
  return (
    <form
      className={boxClassName}
      onSubmit={(event) => {
        event.preventDefault();
        const trimmed = text.trim();
        if (!trimmed || sending) return;
        setSending(true);
        void onSend({ text: trimmed })
          .then(() => setText(""))
          .catch(() => {})
          .finally(() => setSending(false));
      }}
    >
      <div className="flex items-center gap-2">
        <Input
          value={text}
          onChange={(event) => setText(event.target.value)}
          placeholder={placeholder}
          disabled={sending}
        />
        <Button type="submit" size="sm" disabled={sending || !text.trim()}>
          Send
        </Button>
      </div>
      {streamError ? (
        <p role="alert" className="mt-2 text-aux text-destructive">
          {streamError}
        </p>
      ) : null}
    </form>
  );
}
