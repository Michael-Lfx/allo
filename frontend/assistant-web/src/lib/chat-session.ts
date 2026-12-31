export type ChatKind = "main" | "topic" | "visitor" | "common" | "fork" | "task";

export interface ChatSession {
  id: string;
  name: string;
  kind: ChatKind;
  activityAt: string;
  projectPath?: string;
  projectName?: string;
  deviceFolder?: {
    deviceId: string;
    deviceName: string;
    path: string;
  } | null;
  archivedAt?: string | null;
  running?: boolean;
  lastTurnFailed?: boolean;
  awaitingGuardian?: boolean;
  unread?: boolean;
  taskOf?: { conciergeChatId?: string } | null;
}

export type SessionScope = "mine" | "all";
export type ChatListLayout = "agent_only" | "chat_and_agent";

export const DEFAULT_PROJECT_NAME = "default";
export const CONCIERGE_AGENT_ID = "core:concierge";
export const MAIN_CHAT_PATH = "/message";

export function isConciergeChatKind(kind: ChatKind): boolean {
  return kind === "main" || kind === "topic" || kind === "visitor";
}

export function isProjectChat(kind: ChatKind): boolean {
  return kind === "common" || kind === "fork";
}

export function chatPath(id: string, mainChatId?: string | null): string {
  return id === mainChatId ? MAIN_CHAT_PATH : `/chat/${encodeURIComponent(id)}`;
}

export function isChatPath(pathname: string): boolean {
  return pathname === "/chat" || pathname.startsWith("/chat/") || pathname === MAIN_CHAT_PATH;
}

export function activeSessionFromPath(
  pathname: string,
  mainChatId: string | null = null,
): string | null {
  if (pathname === MAIN_CHAT_PATH) return mainChatId;
  const match = pathname.match(/^\/chat\/([^/?#]+)/);
  if (!match) return null;
  try {
    return decodeURIComponent(match[1]);
  } catch {
    return match[1];
  }
}

export function sessionActivityTime(session: ChatSession): number {
  return new Date(session.activityAt).getTime();
}
