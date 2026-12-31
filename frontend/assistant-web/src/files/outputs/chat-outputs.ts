import { createContext, useContext } from "react";
import {
  type ChatOutputDto,
  type ChatOutputsResponse,
  OutputSourceContext,
} from "./project-outputs";
export {
  type ChatOutputsResponse,
  type OutputSource,
  OutputSourceContext,
  projectOutputs,
} from "./project-outputs";

export const chatOutputsKey = (chatId: string) => ["chat-outputs", chatId] as const;

const INDEXING_REFETCH_MS = 3000;

export function useChatOutputs(chatId: string | null) {
  const source = useContext(OutputSourceContext);
  const current = source && source.chatId === chatId ? source : null;
  const isPending = !!current?.loading && !current.outputs.length;
  const isError = !current || (current.unavailable && !current.outputs.length);
  return {
    isPending,
    isError,
    data: current && !isPending && !isError ? { outputs: current.outputs, indexing: current.loading, pushesChanges: true } : undefined,
  };
}

/** How often a list is read again on a timer: only while indexing, on a server that does not push. */
export function indexingRefetchOf(list: ChatOutputsResponse | undefined): number | false {
  return list?.indexing && !list.pushesChanges ? INDEXING_REFETCH_MS : false;
}

/**
 * A thumbnail URL asked at `width`: `w` added to whatever query it carries,
 * since the server may put one in it.
 */
export function thumbnailAt(url: string, width: number): string {
  return `${url}${url.includes("?") ? "&" : "?"}w=${width}`;
}

/**
 * The output a chat message's link points at: a link to a file in the
 * projects folder (its decoded `/projects/…` path), to a shown copy
 * (`/api/assets/…`), or the file's absolute path, as any time it was written
 * or shown named it. A path that names an output as it is, `#` or `?` in its
 * name, is that output; otherwise a query or fragment is left off. Undefined
 * for any other link, a folder's included.
 */
export function outputOfLink(
  outputs: readonly ChatOutputDto[] | undefined,
  path: string,
): ChatOutputDto | undefined {
  if (!outputs) return undefined;
  const named = (link: string) =>
    outputs.find(
      (output) => (output.link !== null && output.link === link) || output.links?.includes(link),
    );
  return named(path) ?? named(path.split(/[?#]/)[0] ?? path);
}

export function useTaskChatOutputs(chatId: string, enabled: boolean) {
  void chatId;
  void enabled;
}

/** What a message link in a chat asks of the chat's outputs. */
export interface OutputLinks {
  /**
   * Opens the Outputs tab on the output `path` links to and answers true, or
   * answers false when `path` is none of the chat's outputs. Reads the list
   * only now, when a link asks.
   */
  open: (path: string) => Promise<boolean>;
}

export const OutputLinksContext = createContext<OutputLinks | null>(null);

/** The chat's outputs as message links see them, or null outside a chat. */
export function useOutputLinks(): OutputLinks | null {
  return useContext(OutputLinksContext);
}

export type ChatOutput = ChatOutputDto;
