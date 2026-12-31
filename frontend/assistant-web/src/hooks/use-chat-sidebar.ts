import { useCallback, useEffect, useState, useSyncExternalStore } from "react";
import type { QueryClient } from "@tanstack/react-query";
import { archiveSession, emitSessionsChanged, subscribeSessionsChanged } from "../lib/chat-api";
import {
  chatPath,
  type ChatListLayout,
  type ChatSession,
  type SessionScope,
  MAIN_CHAT_PATH,
} from "../lib/chat-session";
import {
  type ChatListMode,
  readChatListMode,
  readLastConciergeChatId,
  readLastOrdinaryChatId,
  subscribeChatListMode,
} from "../lib/chat-list-mode";

export const CONCIERGE_CHATS_QUERY_KEY = ["concierge-chats"] as const;

export function conciergeChatsQueryKey(status: string, scope: SessionScope) {
  return ["concierge-chats", status, scope] as const;
}

export function useStoredChatListMode(): ChatListMode | null {
  return useSyncExternalStore(subscribeChatListMode, readChatListMode, readChatListMode);
}

export function useLastOrdinaryChatId(): string | null {
  return useSyncExternalStore(subscribeChatListMode, readLastOrdinaryChatId, readLastOrdinaryChatId);
}

export function useLastConciergeChatPath(conciergeChatId: string | null): string {
  const lastId = useSyncExternalStore(
    subscribeChatListMode,
    readLastConciergeChatId,
    readLastConciergeChatId,
  );
  return lastId ? chatPath(lastId, conciergeChatId) : MAIN_CHAT_PATH;
}

export function useChatListLayout(): ChatListLayout | null {
  return "agent_only";
}

export function useChatSessionMayExist(_id: string | null): boolean {
  return false;
}

export function useChatSessions(
  _statusFilter: string,
  _scope: SessionScope,
  _options?: { refetchOnShow?: boolean },
) {
  const [sessions, setSessions] = useState<ChatSession[]>([]);
  const refetch = useCallback(async () => ({ data: sessions }), [sessions]);
  const update = useCallback(
    (updater: (prev: ChatSession[]) => ChatSession[]) => {
      setSessions((prev) => updater(prev));
    },
    [],
  );
  return { sessions, isError: false, refetch, update };
}

export function findCachedChatSession(
  _queryClient: QueryClient,
  _sessionId: string,
): ChatSession | undefined {
  return undefined;
}

export async function refreshChatSessionRow(
  _queryClient: QueryClient,
  _sessionId: string,
): Promise<void> {
  // Offline no-op until backend session list endpoint is connected.
}

export function useConciergeChat(): { chatId: string | null; loading: boolean } {
  return { chatId: null, loading: false };
}

export function useConciergeChats(): Array<{ id: string; unread: number; main?: boolean }> {
  return [];
}

export function useTopicChats(
  _status: string,
  _scope: SessionScope,
): Array<{ id: string; unread: number }> {
  return [];
}

export function useConciergeName(): string {
  return "Flowy";
}

export function useRefreshTopicChats(): () => void {
  return useCallback(() => {}, []);
}

export const chatStatusTopic = "chat:status";

export function chatSessionTopic(sessionId: string): string {
  return `chat:session:${sessionId}`;
}

export function useLiveEvents<T extends Record<string, { schema?: unknown; fn: (payload: never) => void }>>(
  _topic: string,
  _handlers: T,
  _options?: { enabled?: boolean; onReconnect?: () => void },
): void {
  // Offline workspace disables upstream SSE live events.
}

export function useSessionsChanged(listener: () => void): void {
  useEffect(() => subscribeSessionsChanged(listener), [listener]);
}

export function useArchiveSession() {
  return useCallback(async (id: string, archived: boolean) => {
    await archiveSession(id, archived);
    emitSessionsChanged();
  }, []);
}
