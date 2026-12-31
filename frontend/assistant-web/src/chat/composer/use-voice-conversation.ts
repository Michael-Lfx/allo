import { useCallback, useEffect, useRef, useState } from "react";
import type { ConversationStopReason, VoiceCall as Call } from "../VoiceCallHeader";
export type { ConversationStopReason } from "../VoiceCallHeader";

export function useVoiceConversationOffered(call?: Call): boolean {
  return !!call && !call.active;
}

/**
 * The page's voice conversation (`lib/voice-conversation/call.ts`) as the
 * message field of `chatId` sees it. The conversation belongs to the page:
 * leaving this chat or unmounting this field does not end it. While it talks
 * in this chat, its controls are in the chat's header and this field gets its
 * words; while it talks in another, `running` holds and this field stays a
 * plain one.
 * The chat's header offers the conversation (`useVoiceConversationOffered`),
 * and starts it here, in the field it belongs to. A draft with `startChat`
 * can start one too: starting creates the chat.
 * `onTurn` hears of each turn Rome sends to the chat, and the message it is.
 * `onUnsent` gets the guardian's words a conversation ended before sending.
 * `onStopped` hears why a conversation ended on its own.
 */
export function useVoiceConversation({
  chatId,
  startChat,
  call,
  onTurn,
  onUnsent,
  onStopped,
  hidden = false,
}: {
  chatId: string | null | undefined;
  /** The field is on the page but out of sight: the shell's line shows the conversation instead. */
  hidden?: boolean;
  call?: Call;
  startChat?: () => Promise<string>;
  onTurn?: (text: string, inputId: string) => void;
  onUnsent?: (text: string) => void;
  onStopped?: (reason: ConversationStopReason) => void;
}) {
  const handlers = useRef({ onTurn, onUnsent, onStopped });
  handlers.current = { onTurn, onUnsent, onStopped };
  // This field, which owns a conversation it starts in a draft.
  const [token] = useState(() => ({}));
  const field = { token, chatId: chatId ?? null };
  const here = call && (field.chatId === null ? call.owner === token : call.chatId === field.chatId);

  // On the page, this field shows a conversation in its chat; the shell's line shows it otherwise.
  useEffect(
    () =>
      call?.attachCallField({
        token,
        chatId: chatId ?? null,
        hidden,
        onTurn: (text, inputId) => handlers.current.onTurn?.(text, inputId),
        onUnsent: (text) => handlers.current.onUnsent?.(text),
        onStopped: (reason) => handlers.current.onStopped?.(reason),
      }),
    [token, chatId, hidden, call],
  );

  const start = useCallback(() => call?.startCall(token, chatId, startChat), [call, token, chatId, startChat]);

  const active = !!call && call.active && here;
  const stoppedHere =
    call && !call.active && (call.stoppedIn === token || (Boolean(chatId) && call.stoppedIn === chatId));
  // Only the field that says why clears it: a send in another chat leaves it.
  const dismissStopped = useCallback(() => {
    if (stoppedHere) call.dismissCallStopped();
  }, [stoppedHere, call]);
  return {
    /** A conversation talks in this chat. */
    active,
    /** A conversation talks somewhere on the page, here or in another chat. */
    running: !!call?.active,
    /**
     * What Rome has heard of the guardian's turn, not sent yet. Empty while
     * Rome's reply plays: what is heard then may be its own voice.
     */
    heard: active && !(call.replying && call.said.length > 0) ? call.heard : "",
    /** Why the last conversation in this chat ended on its own, or null. */
    stopped: stoppedHere ? call.stopped : null,
    dismissStopped,
    start,
  };
}
