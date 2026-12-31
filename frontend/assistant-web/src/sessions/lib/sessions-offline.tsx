import { createContext, type ReactNode } from "react";
import { Bot } from "@flowy/design-system";

export type RomeSessionType = "webchat" | "webchat_handoff" | "channel" | "action" | "fork" | "subagent";
export type SessionsRange = "24h" | "7d" | "30d" | "all";
export type SessionsMetric = "runs" | "tokens" | "cost" | "errors";
export type SessionsSort = "activity" | SessionsMetric;
export type RunOutcome = "completed" | "interrupted" | "error" | "unknown";
export type SessionMetricsDimension = "app" | "type" | "source" | "agent" | "model" | "project";
export type SessionMetricsInterval = "none" | "hour" | "day" | "week" | "auto";

export type SessionOwnerFilter =
  | { kind: "core" }
  | { kind: "app"; appId: string }
  | { kind: "uninstalled" };
export type SessionSourceFilter = { kind: "noChat" } | { kind: "platform"; platform: string };
export type SessionModelFilter =
  | { kind: "named"; provider?: string; name: string }
  | { kind: "unknown" };

export interface RunUsageSummary {
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  totalTokens: number;
  costUsd: number | null;
  costedRunCount: number;
}

export interface RunOutcomeSummary {
  completed: number;
  interrupted: number;
  error: number;
  unknown: number;
}

export interface RomeSessionOwner {
  type: "core" | "app" | "unknown";
  id: string | null;
  label: string;
  iconUrl: string | null;
}

export interface RomeSessionStats {
  runCount: number;
  usage: RunUsageSummary;
  outcomes: RunOutcomeSummary;
}

export interface RomeSessionExplorerRecord {
  id: string;
  name: string;
  displayTitle: string;
  largeModelSelection: string | null;
  projectName: string;
  projectPath: string | null;
  agentName: string | null;
  type: RomeSessionType;
  platform: string | null;
  accountId: string | null;
  chatId: string | null;
  threadId: string | null;
  placeName: string | null;
  placeKind: "directMessage" | "group" | "thread" | null;
  triggerKind: string | null;
  triggerName: string | null;
  triggerActionName: string | null;
  triggerExecutionId: string | null;
  rootActionExecutionId: string | null;
  parentActionExecutionId: string | null;
  parentSessionId: string | null;
  parentTurnId: string | null;
  createdAt: string;
  activityAt: string;
  messageCount: number;
  owner: RomeSessionOwner;
  stats: RomeSessionStats;
}

export interface RomeSessionsPageResult {
  sessions: RomeSessionExplorerRecord[];
  total: number;
  offset: number;
  limit: number;
  nextOffset: number | null;
  facets: {
    types: { value: string | null; count: number }[];
    platforms: { value: string | null; count: number }[];
  };
}

export type SessionMetricDimensionValue =
  | {
      dimension: "app";
      state: "core" | "installed";
      appId: string;
      label: string;
      iconUrl: string | null;
    }
  | { dimension: "app"; state: "uninstalled"; appId: null; label: string; iconUrl: null }
  | { dimension: "model"; state: "known"; provider: string | null; name: string; label: string }
  | { dimension: "model"; state: "unknown"; label: string }
  | { dimension: "source"; state: "noChat"; platform: null; label: string }
  | { dimension: "source"; state: "platform"; platform: string; label: string }
  | { dimension: "type"; value: string; label: string }
  | { dimension: "agent"; name: string; label: string }
  | { dimension: "project"; path: string | null; label: string }
  | { dimension: "other"; label: string };

export interface SessionMetricValue extends RomeSessionStats {
  key: string;
  sessionCount: number;
}

export interface SessionMetricGroup extends SessionMetricValue {
  dimension: SessionMetricDimensionValue;
  label: string;
  description: string | null;
  iconUrl: string | null;
  kind: "named" | "unknown" | "other";
  lastActivityAt: string;
}

export interface SessionMetricsBucket extends RomeSessionStats {
  bucket: string;
  sessionCount: number;
  values: SessionMetricValue[];
}

export interface SessionMetricsProjection {
  id: string;
  groupBy: SessionMetricsDimension;
  interval: SessionMetricsInterval;
  rankBy: SessionsMetric;
  groups: SessionMetricGroup[];
  buckets: SessionMetricsBucket[];
}

export interface SessionMetricsResponse {
  scope: { from: string | null; to: string; timeZone: string };
  totals: RomeSessionStats & { sessionCount: number };
  projections: SessionMetricsProjection[];
}

export interface RomeSessionLineageEntry {
  id: string;
  displayTitle: string;
  type: RomeSessionType;
  agentName: string | null;
  parentTurnId: string | null;
  activityAt: string;
}

export interface RomeSessionLineage {
  parent: RomeSessionLineageEntry | null;
  children: RomeSessionLineageEntry[];
}

export interface RomeSessionDetail extends RomeSessionExplorerRecord {
  lineage: RomeSessionLineage;
}

export interface ListRomeSessionsOptions {
  agentName?: string;
  limit?: number;
  model?: SessionModelFilter;
  offset?: number;
  outcome?: RunOutcome;
  owner?: SessionOwnerFilter;
  projectPathPrefix?: string;
  query?: string;
  range?: SessionsRange;
  sort?: SessionsSort;
  sortDirection?: "asc" | "desc";
  source?: SessionSourceFilter;
  timeZone?: string;
  type?: RomeSessionType;
}

export interface SessionMetricsOptions extends ListRomeSessionsOptions {
  groupBy: SessionMetricsDimension;
  trendBy: SessionMetricsDimension;
  metric: SessionsMetric;
}

export interface ChatMessage {
  id: string;
  role: string;
  content?: string;
  createdAt?: string;
  [key: string]: unknown;
}

export interface AgentIdentity {
  name: string;
  iconUrl: string | null;
}

export const READ_ONLY_WIDGET_HOST = { readOnly: true } as const;
export const WidgetHostContext = createContext<{ readOnly: boolean }>(READ_ONLY_WIDGET_HOST);

export function RomeLogo({ className, ...props }: { className?: string; "aria-hidden"?: boolean }) {
  return <Bot className={className} {...props} />;
}

export function artifactLocalName(name: string): string {
  const parts = name.split(":");
  return parts.length > 1 ? parts[parts.length - 1] : name;
}

export function modelDisplayName(model: string | null | undefined): string {
  if (!model) return "Unknown";
  return model.replace(/[-_]+/g, " ");
}

const EMPTY_STATS: RomeSessionStats = {
  runCount: 0,
  usage: {
    inputTokens: 0,
    outputTokens: 0,
    cacheReadTokens: 0,
    cacheWriteTokens: 0,
    totalTokens: 0,
    costUsd: null,
    costedRunCount: 0,
  },
  outcomes: { completed: 0, interrupted: 0, error: 0, unknown: 0 },
};

export async function listRomeSessions(
  options: ListRomeSessionsOptions = {},
): Promise<RomeSessionsPageResult> {
  return {
    sessions: [],
    total: 0,
    offset: options.offset ?? 0,
    limit: options.limit ?? 50,
    nextOffset: null,
    facets: { types: [], platforms: [] },
  };
}

export async function getSessionMetrics(
  options: SessionMetricsOptions,
): Promise<SessionMetricsResponse> {
  const now = new Date().toISOString();
  return {
    scope: { from: null, to: now, timeZone: options.timeZone ?? "UTC" },
    totals: { ...EMPTY_STATS, sessionCount: 0 },
    projections: [],
  };
}

export async function getRomeSession(_sessionId: string): Promise<RomeSessionDetail | null> {
  return null;
}

export async function listRomeSessionMessages(_sessionId: string): Promise<ChatMessage[] | null> {
  return [];
}

export function useLiveSessionTurn(
  _sessionId: string,
  _enabled: boolean,
  _reload: () => Promise<void> | void,
  _onError: (message: string | null) => void,
): null {
  return null;
}

export function ReadOnlySessionChat(_props: {
  sessionId: string;
  identity: AgentIdentity;
  messages: ChatMessage[];
  liveTurn?: unknown;
}): ReactNode {
  return null;
}
