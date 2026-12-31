import {
  type ChatKind,
  type ChatListLayout,
  isProjectChat,
  MAIN_CHAT_PATH,
} from "./chat-session";
import { isApplePlatform } from "./platform";
import { readStored, writeStored } from "./stored-preference";

export type ChatListMode = "chat" | "concierge";

const MODE_STORAGE_KEY = "rome-chat-list-mode";
const LAST_CHAT_STORAGE_KEY = "rome-last-ordinary-chat";
const LAST_CONCIERGE_STORAGE_KEY = "rome-last-concierge-chat";

const state: {
  mode: ChatListMode | null;
  lastChatId: string | null;
  lastConciergeId: string | null;
} = {
  mode: null,
  lastChatId: null,
  lastConciergeId: null,
};
const listeners = new Set<() => void>();

export function loadChatListModeFromStorage(): void {
  const mode = readStored(MODE_STORAGE_KEY);
  state.mode = mode === "chat" || mode === "concierge" ? mode : null;
  state.lastChatId = readStored(LAST_CHAT_STORAGE_KEY) || null;
  state.lastConciergeId = readStored(LAST_CONCIERGE_STORAGE_KEY) || null;
  for (const listener of listeners) listener();
}
if (typeof window !== "undefined") loadChatListModeFromStorage();

export function subscribeChatListMode(listener: () => void): () => void {
  listeners.add(listener);
  return () => void listeners.delete(listener);
}

export function readChatListMode(): ChatListMode | null {
  return state.mode;
}

export function writeChatListMode(mode: ChatListMode): void {
  writeStored(MODE_STORAGE_KEY, mode);
  if (state.mode === mode) return;
  state.mode = mode;
  for (const listener of listeners) listener();
}

export function readLastOrdinaryChatId(): string | null {
  return state.lastChatId;
}

export function writeLastOrdinaryChatId(id: string): void {
  writeStored(LAST_CHAT_STORAGE_KEY, id);
  if (state.lastChatId === id) return;
  state.lastChatId = id;
  for (const listener of listeners) listener();
}

export function readLastConciergeChatId(): string | null {
  return state.lastConciergeId;
}

export function writeLastConciergeChatId(id: string): void {
  writeStored(LAST_CONCIERGE_STORAGE_KEY, id);
  if (state.lastConciergeId === id) return;
  state.lastConciergeId = id;
  for (const listener of listeners) listener();
}

export function chatListModeOf({
  layout,
  conciergeAvailable,
  stored,
}: {
  layout: ChatListLayout | null;
  conciergeAvailable: boolean;
  stored: ChatListMode | null;
}): ChatListMode {
  if (!conciergeAvailable) return "chat";
  if (layout === "agent_only") return "concierge";
  return stored ?? (layout === null ? "concierge" : "chat");
}

export function modeOfChatKind(kind: ChatKind): ChatListMode {
  return isProjectChat(kind) ? "chat" : "concierge";
}

export function railChatHref(
  mode: ChatListMode,
  lastOrdinaryChatId: string | null,
  lastOrdinaryChatExists: boolean,
  conciergeChatPath: string = MAIN_CHAT_PATH,
): string {
  if (mode === "concierge") return conciergeChatPath;
  return lastOrdinaryChatId && lastOrdinaryChatExists
    ? `/chat/${encodeURIComponent(lastOrdinaryChatId)}`
    : "/chat";
}

export function newChatShortcutForPlatform(
  platform = typeof navigator === "undefined" ? "" : navigator.platform,
): string {
  return isApplePlatform(platform) ? "⌘ ⇧ O" : "Ctrl ⇧ O";
}

export function newChatTarget(
  mode: ChatListMode,
  search = "",
): { to: string; state?: { conciergeTopic: true } } {
  return mode === "concierge"
    ? { to: `/chat${search}`, state: { conciergeTopic: true } }
    : { to: `/chat${search}` };
}
