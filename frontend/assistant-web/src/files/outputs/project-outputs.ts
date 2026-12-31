import { createContext } from "react";
import type { Asset, Message } from "../../assistant-api/decode";
import type { SessionController } from "../../assistant-api/session";

type TaskSource = { taskId: string; title: string; latest: Asset | null };

export interface ChatOutputDto {
  id: string;
  asset: Asset;
  name: string;
  mimeType: string;
  at: string | null;
  from: { chatId: string; name: string } | null;
  missing: boolean;
  link: string | null;
  links?: string[];
  thumbnailUrl?: string | null;
  shareable?: boolean;
  share?: { id?: string; url?: string; stale: boolean } | null;
}

export interface ChatOutputsResponse {
  outputs: ChatOutputDto[];
  indexing?: boolean;
  pushesChanges?: boolean;
}

export type OutputSource = {
  app: SessionController;
  chatId: string;
  outputs: ChatOutputDto[];
  loading: boolean;
  unavailable: boolean;
};

export const OutputSourceContext = createContext<OutputSource | null>(null);

type OutputMessage=Pick<Message,"assets"|"createdAt"> & Partial<Pick<Message,"origin"|"taskId">>;

// Work is scoped to a task. A Main report or forward may reference separate
// publishing parents, so this display guard must not impose Work scope on them.
export function visibleAssets(message:OutputMessage){
  return message.origin==="work"
    ? message.assets.filter(asset=>asset.taskId===message.taskId)
    : message.assets;
}

// Neither a file name nor an asset ID on its own identifies a PA revision.
export function projectOutputs(messages: OutputMessage[], tasks: TaskSource[], taskId: string | null) {
  const outputs = new Map<string, ChatOutputDto>();
  const names = new Map(tasks.map(task => [task.taskId, task.title]));
  function add(asset: Asset, at: string | null) {
    if (taskId !== null && asset.taskId !== taskId) return;
    const id = JSON.stringify([asset.taskId, asset.parentId, asset.assetId, asset.revision]);
    if (outputs.has(id)) return;
    const name = names.get(asset.taskId);
    outputs.set(id, {
      id, asset, at, name: asset.name, mimeType: asset.mediaType, missing: false, link: null,
      from: name ? {chatId: asset.taskId, name} : null,
    });
  }
  for (const message of [...messages].reverse()) {
    for (const asset of visibleAssets(message)) add(asset, message.createdAt);
  }
  for (const task of tasks) if (task.latest?.taskId===task.taskId) add(task.latest, null);
  return [...outputs.values()];
}
