// Source-neutral project sync client. PA has no sync transport yet, so every
// remote read/write fails closed with SyncApiError(501) without issuing network calls.

export type SyncState =
  | "unlinked"
  | "linked"
  | "syncing"
  | "ahead"
  | "behind"
  | "diverged"
  | "conflict"
  | "error";

export interface SyncStatus {
  state: SyncState;
  ref?: string;
  defaultRef?: string;
  remoteLabel?: string;
  remoteUrl?: string;
  sourceId?: string;
  private?: boolean;
  changes?: { added: number; modified: number; removed: number };
  ahead?: number;
  behind?: number;
  lastSyncedAt?: string;
  message?: string;
  resolvedCase?: "empty-empty" | "empty-remote" | "local-empty" | "local-remote";
}

export interface ChangedFile {
  path: string;
  change: "added" | "modified" | "removed";
}

export interface ChangeDiff {
  path: string;
  patch: string;
  truncated?: boolean;
}

export interface RemoteTarget {
  sourceId: string;
  locator: Record<string, unknown>;
  label: string;
}

export interface RemoteTargetCandidate extends RemoteTarget {
  description?: string;
  group?: string;
  isEmpty?: boolean;
}

export interface SyncGroup {
  id: string;
  label: string;
  icon?: string;
}

export interface SyncSourceInfo {
  id: string;
  label: string;
  icon?: string;
  authProvider?: string;
  available: boolean;
  reason?: string;
  connectUrl?: string | null;
}

export type LinkStrategy = "auto" | "pull-remote" | "push-local" | "merge";

export class SyncApiError extends Error {
  readonly status: number;
  constructor(message: string, status: number) {
    super(message);
    this.name = "SyncApiError";
    this.status = status;
  }
}

function unavailable(): never {
  throw new SyncApiError("Sync capability unavailable", 501);
}

export async function listSyncSources(): Promise<SyncSourceInfo[]> {
  unavailable();
}

export async function listSyncGroups(_source: string): Promise<SyncGroup[]> {
  unavailable();
}

export async function listSyncTargets(
  _source: string,
  _query?: string,
): Promise<RemoteTargetCandidate[]> {
  unavailable();
}

export async function createSyncTarget(_input: {
  source: string;
  name: string;
  group?: string;
  private?: boolean;
  description?: string;
}): Promise<RemoteTarget> {
  unavailable();
}

export async function linkProject(_input: {
  projectPath: string;
  source: string;
  target: RemoteTarget;
  strategy?: LinkStrategy;
}): Promise<SyncStatus> {
  unavailable();
}

export async function getSyncStatus(_projectPath: string): Promise<SyncStatus> {
  unavailable();
}

export async function getSyncChanges(_projectPath: string): Promise<ChangedFile[]> {
  unavailable();
}

export async function getSyncChangeDiff(_projectPath: string, _path: string): Promise<ChangeDiff> {
  unavailable();
}

export async function restoreSyncChange(_projectPath: string, _path: string): Promise<ChangedFile[]> {
  unavailable();
}

export async function restoreAllSyncChanges(_projectPath: string): Promise<ChangedFile[]> {
  unavailable();
}

export async function resetSyncToDefault(_projectPath: string): Promise<SyncStatus> {
  unavailable();
}

export async function runSync(
  _projectPath: string,
  _direction: "push" | "pull" | "both",
): Promise<SyncStatus> {
  unavailable();
}

export interface SyncStatePresentation {
  label: string;
  tone: "neutral" | "ok" | "busy" | "attention" | "error";
}

export function presentSyncState(state: SyncState): SyncStatePresentation {
  switch (state) {
    case "unlinked":
      return { label: "Not connected", tone: "neutral" };
    case "linked":
      return { label: "Up to date", tone: "ok" };
    case "syncing":
      return { label: "Syncing…", tone: "busy" };
    case "ahead":
      return { label: "Changes to upload", tone: "attention" };
    case "behind":
      return { label: "Updates available", tone: "attention" };
    case "diverged":
      return { label: "Local and remote both changed", tone: "attention" };
    case "conflict":
      return { label: "Needs your attention", tone: "error" };
    case "error":
      return { label: "Sync problem", tone: "error" };
    default:
      return { label: "Unknown", tone: "neutral" };
  }
}
