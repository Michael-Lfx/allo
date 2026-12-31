import {useBackendStubs} from "../../../backend-stubs";
import { lazy as reactLazy, useCallback, useMemo, useState, type ReactNode } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ApiError } from "../../../lib/fetch-json";
import type { ConnectionsView } from "../../../connections/lib/connections-offline";

// ── Recap settings ───────────────────────────────────────────────────────────
export type RecapThreshold = "short" | "medium" | "long";
export type RecapAudioSpeed = "slower" | "normal" | "faster" | "fastest";
export interface RecapSettings {
  enabled: boolean;
  createAudio: boolean;
  threshold: RecapThreshold;
  audioSpeed: RecapAudioSpeed;
}
export function isRecapThreshold(value: unknown): value is RecapThreshold {
  return value === "short" || value === "medium" || value === "long";
}
export function isRecapAudioSpeed(value: unknown): value is RecapAudioSpeed {
  return value === "slower" || value === "normal" || value === "faster" || value === "fastest";
}

// ── Models & Providers ───────────────────────────────────────────────────────
export type DefaultModelProvider = "anthropic" | "openai" | "credits" | "rome_credits";
export type SignedInProviders = Record<DefaultModelProvider, boolean>;
export type ModelSelectionId = string;
export const CLAUDE_OPUS_SELECTION = "claude-opus-4-6";
export const CLAUDE_SONNET_SELECTION = "claude-sonnet-4-6";
export const CODEX_MEDIUM_SELECTIONS = ["gpt-5.3-codex"] as const;
export const CODEX_STRONG_SELECTIONS = ["gpt-5.4"] as const;
export const MODEL_CATALOG: ReadonlyArray<{
  id: string;
  modelId: string;
  label: string;
  provider?: string;
}> = [];
export const CUSTOM_ANTHROPIC_PROVIDER_ID = "custom" as const;
export const NODE_CONSOLE_PATH = "/node";
export type AnthropicCompatibleConfigurationId = string;

export interface AnthropicCompatibleProviderSummary {
  id: string;
  kind?: "builtin" | "custom" | string;
  name: string;
  baseUrl: string;
  apiKeyEnvVar: string;
  configured?: boolean;
  active?: boolean;
  model?: string | null;
  env?: Record<string, string>;
}

export interface DefaultProviderState {
  provider: DefaultModelProvider | null;
  signedIn: SignedInProviders;
  note?: { from: DefaultModelProvider; to: DefaultModelProvider; at: string };
  followingChats?: number;
  romeCreditsUsable?: boolean;
  autoModel?: string | null;
  newChatModels?: string[];
  geminiPilot?: { connected: boolean; pending?: boolean; revision?: string; cleanupOnly?: boolean };
}

export interface RomeCreditsView {
  grantedMicros: string;
  balanceMicros: string;
  availableMicros: string;
  enabled: boolean;
  models?: string[];
}

export const AI_TOOLS_REFETCH_MS = 30 * 60 * 1000;

export function useAiToolsStatus<T = unknown>() {
  return useQuery<T | undefined>({
    queryKey: ["ai-tools", "status"],
    queryFn: async () => { throw new ApiError(501,"Unavailable offline","UNAVAILABLE") },
    enabled: false,
  });
}

export function useApiProviders<T = unknown>() {
  return useQuery<T | undefined>({
    queryKey: ["ai-tools", "api-providers"],
    queryFn: async () => { throw new ApiError(501,"Unavailable offline","UNAVAILABLE") },
    enabled: false,
  });
}

function rejectOfflineWrite():never {
  throw new ApiError(501, "Unavailable offline", "UNAVAILABLE");
}

export function useKeepApiProvider<C extends { env?: unknown } = { env?: unknown }>() {
  return useCallback((_providerIdOrConfig: string | C | null, _config?: C) => rejectOfflineWrite(), []);
}

export function useRomeCredits(_enabled: boolean) {
  return useQuery<RomeCreditsView | null>({
    queryKey: ["ai-tools", "rome-credits"],
    queryFn: async () => null,
    enabled: false,
  });
}

export function useRereadAiTools() {
  return useCallback(async (): Promise<boolean> => false, []);
}

export function useDefaultProvider(_opts?: { refetchInterval?: number }) {
  return useQuery<DefaultProviderState | null>({
    queryKey: ["ai-tools", "default"],
    queryFn: async () => null,
    enabled: false,
  });
}

export function useInvalidateDefaultProvider() {
  const cache=useQueryClient();
  return useCallback(() => cache.invalidateQueries({queryKey:["ai-tools","default"],refetchType:"none"}), [cache]);
}

export function useDismissDefaultProviderNote() {
  return useMutation({
    mutationFn: async () => {
      throw new ApiError(501, "Unavailable offline", "UNAVAILABLE");
    },
  });
}

// ── Favors types ─────────────────────────────────────────────────────────────
export type FavorLedgerKind =
  | "initial_grant"
  | "recharge"
  | "action_request_debit"
  | "action_request_credit"
  | "refund"
  | "operator_adjustment";

export interface FavorBalanceView {
  userId: string;
  available: number;
  lifetimeEarned: number;
  lifetimeSpent: number;
  updatedAt: string;
}

export interface FavorLedgerEntryView {
  id: string;
  userId: string;
  actionRequestId: string | null;
  rechargeId: string | null;
  amount: number;
  kind: FavorLedgerKind;
  operationKey: string;
  metadata: Record<string, unknown>;
  createdAt: string;
}

export interface FavorLedgerPage {
  entries: FavorLedgerEntryView[];
  nextCursor: string | null;
}

export interface FavorRechargePackView {
  id: string;
  favors: number;
  displayPrice?: string;
}

export interface FavorRechargePackList {
  packs: FavorRechargePackView[];
}

export interface FavorRechargeCheckout {
  url: string;
}

export interface FavorActionRequestView {
  id: string;
  actionName: string;
  displayPayload: { title?: unknown; summary?: unknown; fields?: unknown };
  requesterAppId: string;
  failureReason?: string | null;
  status: string;
  dispatchStatus?: string;
  title?: string;
  description?: string;
  amount?: number;
  createdAt: string;
  updatedAt?: string;
  [key: string]: unknown;
}

export interface FavorActionRequestSyncPage {
  requests: FavorActionRequestView[];
  nextCursor?: string | null;
}

export interface FavorActionAuthorization {
  requestId: string;
  status: string;
  authorizationUrl?: string | null;
  [key: string]: unknown;
}

// ── Lightweight zod-free schema adapters for B1 compliance ───────────────────
function passthroughSchema<T>() {
  return {
    safeParse(raw: unknown): { success: true; data: T } | { success: false } {
      if (raw && typeof raw === "object") return { success: true, data: raw as T };
      return { success: false };
    },
    parse(raw: unknown): T {
      return raw as T;
    },
  };
}

export interface ComputerUseStatus {
  daemon: { status: "running" | "unavailable"; version: string | null };
  checkedAt: string;
  connections: Array<{
    id: string;
    name: string | null;
    cli: "opencli";
    status: "connected" | "disconnected" | "unknown";
    version: string | null;
    lastSeenAt: string | null;
  }>;
}
export const computerUseStatusSchema = passthroughSchema<ComputerUseStatus>();

export interface DevicesStatus {
  connection:
    | "not_running"
    | "not_configured"
    | "unavailable"
    | "incompatible"
    | "stopped"
    | "connecting"
    | "online"
    | "retrying"
    | "revoked"
    | "superseded";
  devices: Array<{
    id: string;
    name: string;
    platform: string | null;
    status: "connected" | "not_connected" | "unknown";
    lastSeenAt?: string;
    problem?: string;
    needsUpdate?: boolean;
  }>;
}
export const devicesStatusSchema = passthroughSchema<DevicesStatus>();
export const lastDevicesSchema = passthroughSchema<{
  devices: DevicesStatus["devices"];
}>();

// ── Voice types & offline hooks ──────────────────────────────────────────────
export const VOICE_CONVERSATION_VOICES = [
  { id: "Iris", gender: "female" },
  { id: "Grace", gender: "female" },
  { id: "Nina", gender: "female" },
  { id: "Adrian", gender: "male" },
  { id: "Daniel", gender: "male" },
  { id: "Reid", gender: "male" },
] as const;
export type VoiceConversationVoice = (typeof VOICE_CONVERSATION_VOICES)[number]["id"];
export const VOICE_CONVERSATION_SPEEDS = [0.9, 1, 1.1, 1.2, 1.3] as const;

export interface VoiceConversationSettings {
  voice: VoiceConversationVoice;
  speed: number;
  instructions?: string;
  autoEnd?: boolean;
}
export const voiceConversationSettingsSchema = passthroughSchema<VoiceConversationSettings>();

export type VoiceInputPlaceUnknown =
  | "rome-cloud-unreachable"
  | "rome-cloud-not-configured"
  | "rome-cloud-signed-out";

export interface VoiceInputInfo {
  available: boolean;
  place: { label?: string; provider?: string; model?: string; region?: string } | null;
  placeUnknown?: VoiceInputPlaceUnknown | null;
}

export interface VoiceTermsSetting {
  send: boolean;
  exists: boolean;
}
export type VoiceTermsSettingUpdate = { send: boolean } | { create: true };
export const voiceTermsSettingSchema = passthroughSchema<VoiceTermsSetting>();

export function useVoiceInputInfo(_options?: { refetchOnMount?: "always" }) {
  return useQuery<VoiceInputInfo>({
    queryKey: ["voice-input", "info"],
    queryFn: async () => ({ available: false, place: null }),
    enabled: false,
  });
}

export function useVoiceConversationInfo() {
  return useQuery<{ available: boolean }>({
    queryKey: ["voice-conversation", "info"],
    queryFn: async () => ({ available: false }),
    enabled: false,
  });
}

export interface VoiceCallState {
  active: boolean;
  chatId: string | null;
  status: string;
  muted: boolean;
  folded: boolean;
  mounted: boolean;
  attached: boolean;
  startedAt: number | null;
  stoppedReason?: string | null;
}

const IDLE_VOICE_CALL: VoiceCallState = {
  active: false,
  chatId: null,
  status: "idle",
  muted: false,
  folded: false,
  mounted: false,
  attached: false,
  startedAt: null,
};

export function endCall(_arg?: unknown): void {}
export function useVoiceCallSelect<T>(pick: (call: VoiceCallState) => T): T {
  return pick(IDLE_VOICE_CALL);
}

export interface PcmPlayer {
  play(chunk: Uint8Array | ArrayBuffer | Int16Array, sampleRate?: number): void;
  clear(): void;
  ahead(): number;
  stop(): void;
  close(): void;
  ended?: Promise<void>;
}
export function createPcmPlayer(): PcmPlayer {
  return {
    play() {},
    clear() {},
    ahead() {
      return 0;
    },
    stop() {},
    close() {},
  };
}

export interface MicrophoneOption {
  id: string;
  label: string;
}
let pickedMic: MicrophoneOption | null = null;
export function chosenMicrophone(): MicrophoneOption | null {
  return pickedMic;
}
export function chooseMicrophone(option: MicrophoneOption | null): MicrophoneOption | null {
  pickedMic = option;
  return pickedMic;
}
export function findMicrophone(
  chosen: MicrophoneOption | null,
  options: readonly MicrophoneOption[],
): MicrophoneOption | null {
  if (!chosen) return null;
  return (
    options.find((o) => o.id === chosen.id) ??
    (chosen.label ? options.find((o) => o.label === chosen.label) : undefined) ??
    null
  );
}
export async function listMicrophones(): Promise<MicrophoneOption[] | null> {
  return null;
}
export async function revealMicrophones(): Promise<void> { throw new ApiError(501, "Unavailable offline", "UNAVAILABLE"); }

// ── Settings, Connections, Devices, Upgrades, Release notes ──────────────────
export type SettingsMap = Record<string, unknown>;

export function useSettings(_enabled = true) {
  return useQuery<SettingsMap>({
    queryKey: ["settings"],
    queryFn: async () => ({}),
    enabled: false,
  });
}

export function useInvalidateSettings() {
  const cache=useQueryClient();
  return useCallback(() => cache.invalidateQueries({queryKey:["settings"],refetchType:"none"}), [cache]);
}

export function usePatchSettings() {
  return useCallback((_patch: SettingsMap) => rejectOfflineWrite(), []);
}

export function useSettingsConnections(enabled: boolean) {
  const backend=useBackendStubs();
  const query=useQuery({
    queryKey:["pa","connections"],
    queryFn:()=>backend.listConnections(),
    enabled,
    retry:false,
  });
  // Summary rows do not authorize a connection or supply a setup ceremony.
  const view:ConnectionsView={kinds:[],connections:[]};
  return {
    ...view,
    summaries:query.data?.ok?query.data.data:null,
    loading:query.isFetching,
    error:query.data?.ok?null:"UNAVAILABLE",
    refresh:async()=>{await query.refetch();return null},
  };
}

export interface UpgradeCheck {
  current: { version: string | null; sha: string | null };
  latest: { version: string };
  upgradeAvailable: boolean;
}
export const UPGRADE_CHECK_PATH = "/api/system/upgrade/check";
export const RESTART_TIMEOUT_MS = 40 * 60_000;

export interface SystemUpgrade {
  upgrade: (target: string) => void;
  pending: boolean;
  targetConflict: boolean;
  error: string | null;
  reset: () => void;
  restartingTo: string | null;
  restartTimedOut: boolean;
  upgradedTo: string | null;
}

export function useSystemUpgrade(_options?: unknown): SystemUpgrade {
  const [error,setError]=useState<string|null>(null);
  return useMemo(
    () => ({
      upgrade: rejectOfflineWrite,
      pending: false,
      targetConflict: false,
      error,
      reset: () => setError(null),
      restartingTo: null,
      restartTimedOut: false,
      upgradedTo: null,
    }),
    [error],
  );
}

export function offeredVersion(check: UpgradeCheck): string | null {
  return check.upgradeAvailable ? check.latest.version : null;
}

export interface ReleaseNotesRangeHighlight {
  text: string;
  pr: number;
  version?: string;
  breaking?: boolean;
}
export interface ReleaseNotesRange {
  status: "complete" | "partial" | "missing" | "failed";
  from: string | null;
  to: string;
  releases: Array<{ version: string; date: string; url: string }>;
  coveredFrom: string | null;
  highlights: { en: ReleaseNotesRangeHighlight[]; zh: ReleaseNotesRangeHighlight[] };
  releaseUrl: string;
  compareUrl: string | null;
}

export function useReleaseNotes(_from: string | null, _to: string | null) {
  return useQuery<ReleaseNotesRange | null>({
    queryKey: ["release-notes", _from, _to],
    queryFn: async () => null,
    enabled: false,
  });
}

export interface UpgradeBannerState {
  phase: "countdown" | "updating" | "stalled";
  targetVersion: string | null;
  deadline: number | null;
  serverNow: number;
  receivedAt: number;
}

export function estimatedServerNow(status: { serverNow: number; receivedAt: number }): number {
  return status.serverNow + Math.max(0, Date.now() - status.receivedAt);
}

export function useUpgradeStatus() {
  return {
    state: null as UpgradeBannerState | null,
    banner: null as UpgradeBannerState | null,
    busy: false,
    error: null as string | null,
    updateNow: async () => false,
    upgradeNow: async () => false,
    defer: async () => false,
    skip: async () => false,
    dismissStalled: () => {},
    dismiss: () => {},
  };
}

export function useDeviceManage(_onRemoved?: (deviceId: string) => void) {
  return {
    remove: async (_deviceId: string) => { throw new ApiError(501, "Unavailable offline", "UNAVAILABLE"); },
    rename: async (_deviceId: string, _name: string) => { throw new ApiError(501, "Unavailable offline", "UNAVAILABLE"); },
    removingId: null as string | null,
    busy: false,
  };
}

export function useThisDevice(_onChange?: () => void) {
  return null as {
    id: string;
    name: string;
    platform?: string | null;
    version?: string | null;
    status?: string;
    [key: string]: unknown;
  } | null;
}

export function loadedConciergeChatId(_queryClient?: unknown): string | null {
  return null;
}

// ── Miscellaneous helpers & inert component stubs ────────────────────────────
export const ADVANCED_EASTER_EGG_ART = "";
export const ADVANCED_EASTER_EGG_INITIAL_SEQUENCE = { index: 0 };
export function advanceAdvancedEasterEggSequence(
  state: { index: number },
  _event: unknown,
): { state: { index: number }; unlocked: boolean } {
  return { state, unlocked: false };
}

export function desktopMacPermissions(): null {
  return null;
}
export async function beginInstanceEnroll(): Promise<{ ok: boolean; error?: string }> {
  return { ok: false, error: "Unavailable offline" };
}
export const lazy = reactLazy;

let presMode = false;
export function setPresentationMode(on: boolean): void {
  presMode = on;
}
export function usePresentationMode(): boolean {
  return presMode;
}
export function patchQueries<T = unknown>(
  _client: unknown,
  _key: readonly unknown[],
  _updater: (prev: T | undefined) => T,
): void {}

export function relativeTime(iso: string | null | undefined, _locale?: string): string {
  if (!iso) return "";
  return new Date(iso).toLocaleString();
}

export async function offlineSettingsRequest(_path: string, _init?: RequestInit): Promise<Response> {
  return new Response(JSON.stringify({ error: "Setting unavailable offline" }), {
    status: 501,
    headers: { "Content-Type": "application/json" },
  });
}

// ── Inert sibling components not in C7 fidelity targets ──────────────────────
export type RelayOwnerFailures = {
  id?: string;
  message?: string;
  at?: string;
  [key: string]: unknown;
};
export function RelayOwnerFailuresList(_props: { failures?: RelayOwnerFailures[]; [key: string]: unknown }) {
  return null;
}
export function TeamSection(_props: Record<string, unknown>) {
  return null;
}
export function ThisMacSettings(_props: Record<string, unknown>) {
  return null;
}
export function HangUpIcon({ className }: { className?: string }) {
  return <span className={className} aria-hidden />;
}
export type NodeNavigation = {
  href?: (id: string) => string;
  navigate?: (href: string) => void;
  openDevice?: (id: string) => void;
  [key: string]: unknown;
};
export function NodeDeviceCard(_props: Record<string, unknown>) {
  return null;
}
export function NodeDevices(_props: Record<string, unknown>): ReactNode {
  return null;
}
export function TerminalModal(_props: Record<string, unknown>): ReactNode {
  return null;
}
export function ChatGPTLoginModal(_props: Record<string, unknown>): ReactNode {
  return null;
}
export function CodexDeviceLoginModal(_props: Record<string, unknown>): ReactNode {
  return null;
}
