import { ApiError } from "./fetch-json";
import type { ChatSession, SessionScope } from "./chat-session";

export type { SessionScope };

const unavailable = () => new ApiError(501, "Chat session mutation unavailable offline", "UNAVAILABLE");

export async function getSession(_id: string): Promise<ChatSession | null> {
  return null;
}

export async function renameSession(_id: string, _name: string): Promise<void> {
  throw unavailable();
}

export async function deleteSession(_id: string): Promise<void> {
  throw unavailable();
}

export async function archiveSession(_id: string, _archived: boolean): Promise<void> {
  throw unavailable();
}

const sessionListeners = new Set<() => void>();

export function emitSessionsChanged(): void {
  for (const listener of sessionListeners) listener();
}

export function subscribeSessionsChanged(listener: () => void): () => void {
  sessionListeners.add(listener);
  return () => void sessionListeners.delete(listener);
}
