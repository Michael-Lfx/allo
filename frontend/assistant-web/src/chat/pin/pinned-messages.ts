import { createContext, useCallback, useContext, useMemo, useState } from "react";
const MAX_PINNED_MESSAGES = 10;
type PinnedMessage = Pick<ReplySource, "messageId" | "text" | "author"> & { pinnedAt: string };
import type { ReplySource } from "../reply/reply-source";

export interface PinnedMessages {
  chatId: string;
  /** Oldest first. */
  pins: PinnedMessage[];
  isPinned: (source: ReplySource) => boolean;
  /** Pins `source`, or unpins it when it is pinned. */
  toggle: (source: ReplySource) => void;
  unpin: (pin: PinnedMessage) => void;
}

/**
 * Whether `pin` holds `source`. The bubbles of one Concierge message share
 * its id, and each quotes its own text, so a pin is its id and its text.
 */
function holds(pin: PinnedMessage, source: Pick<PinnedMessage, "messageId" | "text">): boolean {
  return pin.messageId === source.messageId && pin.text === source.text;
}

/** Keep the current chat's pins in memory only. */
export function usePinnedMessagesState(chatId: string | null): PinnedMessages | null {
  const [held, setHeld] = useState<{chatId: string | null; pins: PinnedMessage[]}>({ chatId, pins: [] });
  if (held.chatId !== chatId) setHeld({ chatId, pins: [] });
  const pins = held.chatId === chatId ? held.pins : [];
  const save = useCallback(
    (update: (current: PinnedMessage[]) => PinnedMessage[]) => {
      if (!chatId) return;
      setHeld(current => current.chatId === chatId ? { chatId, pins: update(current.pins) } : current);
    },
    [chatId],
  );

  const toggle = useCallback(
    (source: ReplySource) =>
      source.sessionId === chatId && save((current) =>
        current.some((pin) => holds(pin, source))
          ? current.filter((pin) => !holds(pin, source))
          : [
              ...current,
              {
                messageId: source.messageId,
                text: source.text,
                author: source.author,
                pinnedAt: new Date().toISOString(),
              },
            ].slice(-MAX_PINNED_MESSAGES),
      ),
    [save, chatId],
  );

  const unpin = useCallback(
    (unpinned: PinnedMessage) => save((current) => current.filter((pin) => !holds(pin, unpinned))),
    [save],
  );

  const isPinned = useCallback(
    (source: ReplySource) => pins.some((pin) => holds(pin, source)),
    [pins],
  );

  return useMemo(
    () => (chatId ? { chatId, pins, isPinned, toggle, unpin } : null),
    [chatId, pins, isPinned, toggle, unpin],
  );
}

const PinnedMessagesContext = createContext<PinnedMessages | null>(null);

export const PinnedMessagesProvider = PinnedMessagesContext.Provider;

/** The open chat's pins, or null where messages cannot be pinned, as on a share page. */
export function usePinnedMessages(): PinnedMessages | null {
  return useContext(PinnedMessagesContext);
}
