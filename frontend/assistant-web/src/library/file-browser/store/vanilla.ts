import { useSyncExternalStore } from "react";
import type { FileBrowserTreeNode } from "../../../lib/file-browser-tree";

export type FileKind = "text" | "image" | "pdf" | "docx" | "audio" | "video" | "binary";

export interface StoreApi<T> {
  getState: () => T;
  setState: (
    partial: Partial<T> | ((state: T) => Partial<T> | T),
    replace?: boolean,
  ) => void;
  subscribe: (listener: (state: T, prevState: T) => void) => () => void;
}

export type StateCreator<T extends object> = (
  set: StoreApi<T>["setState"],
  get: StoreApi<T>["getState"],
  api: StoreApi<T>,
) => T;

function createStoreImpl<T extends object>(initializer: StateCreator<T>): StoreApi<T> {
  let state!: T;
  const listeners = new Set<(state: T, prevState: T) => void>();
  const getState = () => state;
  const setState: StoreApi<T>["setState"] = (partial, replace) => {
    const next = typeof partial === "function" ? partial(state) : partial;
    if (Object.is(next, state)) return;
    const prev = state;
    state = replace ? (next as T) : Object.assign({}, state, next);
    for (const listener of listeners) listener(state, prev);
  };
  const subscribe: StoreApi<T>["subscribe"] = (listener) => {
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  };
  const api: StoreApi<T> = { getState, setState, subscribe };
  state = initializer(setState, getState, api);
  return api;
}

export function createStore<T extends object>(initializer: StateCreator<T>): StoreApi<T>;
export function createStore<T extends object>(): (initializer: StateCreator<T>) => StoreApi<T>;
export function createStore<T extends object>(initializer?: StateCreator<T>) {
  return initializer ? createStoreImpl(initializer) : createStoreImpl;
}

export function useStore<T, U>(api: StoreApi<T>, selector: (state: T) => U): U {
  return useSyncExternalStore(
    api.subscribe,
    () => selector(api.getState()),
    () => selector(api.getState()),
  );
}

export interface BrowserResponse {
  ok: boolean;
  status: number;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  json: () => Promise<any>;
}

export interface BrowserDataSource {
  listTree?: (path?: string) => Promise<FileBrowserTreeNode[]>;
  resolvePath?: (path: string) => Promise<{ type: "file" | "directory" | "missing"; path: string }>;
  readFile?: (path: string) => Promise<unknown>;
  searchFiles?: (query: string) => Promise<unknown>;
  readHistory?: (path: string) => Promise<unknown>;
}

const dataSources = new Map<string, BrowserDataSource>();

export function registerBrowserDataSource(apiBasePath: string, source: BrowserDataSource | null) {
  if (source) dataSources.set(apiBasePath, source);
  else dataSources.delete(apiBasePath);
}

function unavailable(status = 501, error = "unavailable"): BrowserResponse {
  return { ok: false, status, json: async () => ({ error }) };
}

// Offline PA transport: never issues network requests; resolves only host-registered read sources.
export async function browserRequest(
  url: string,
  init?: { method?: string; body?: string; headers?: Record<string, string>; signal?: AbortSignal; keepalive?: boolean },
): Promise<BrowserResponse> {
  const method = (init?.method ?? "GET").toUpperCase();
  if (method !== "GET") return unavailable(501, "unavailable");
  const [pathname, search = ""] = url.split("?");
  const params = new URLSearchParams(search);
  for (const [base, source] of dataSources) {
    if (!pathname.startsWith(base + "/")) continue;
    const endpoint = pathname.slice(base.length + 1);
    if (endpoint === "tree" && source.listTree) {
      const data = await source.listTree(params.get("path") ?? undefined);
      return { ok: true, status: 200, json: async () => data };
    }
    if (endpoint === "resolve" && source.resolvePath) {
      const data = await source.resolvePath(params.get("path") ?? "");
      return { ok: true, status: 200, json: async () => data };
    }
    if (endpoint === "file" && source.readFile) {
      const data = await source.readFile(params.get("path") ?? "");
      if (data === null) return unavailable(404, "not found");
      return { ok: true, status: 200, json: async () => data };
    }
    if (endpoint === "search" && source.searchFiles) {
      const data = await source.searchFiles(params.get("q") ?? "");
      return { ok: true, status: 200, json: async () => data };
    }
    if (endpoint === "history" && source.readHistory) {
      const data = await source.readHistory(params.get("path") ?? "");
      return { ok: true, status: 200, json: async () => data };
    }
  }
  return unavailable(501, "unavailable");
}

export async function browserUpload<T>(
  _url: string,
  _body: FormData,
  _onProgress?: (loaded: number, total: number, finishing: boolean) => void,
): Promise<{ ok: boolean; data: T }> {
  return { ok: false, data: { error: "unavailable" } as T };
}
