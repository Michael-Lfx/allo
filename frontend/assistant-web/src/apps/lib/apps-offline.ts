import { useQueryClient } from "@tanstack/react-query";
import { useCallback, useMemo, useState, type ComponentType, type ReactNode } from "react";
import type { TFunction } from "i18next";
import i18n from "i18next";
import { APP_NAV as SHELL_APP_NAV } from "../../shell/builtin-nav";
import { ApiError } from "../../lib/fetch-json";

// ── App & Store types ────────────────────────────────────────────────────────
export interface SourceDirSource {
  mode: "source";
  path: string;
}
export interface BundleSource {
  mode: "bundle";
  path: string;
}
export interface AppstoreSource {
  mode: "appstore";
  listingId: string;
  version: string;
  contentHash?: string;
}
export type SpecSource = SourceDirSource | BundleSource | AppstoreSource;

export type AppRemixStoreIntent = { listingId: string; version: string };
export type AppRemixStorePin = AppRemixStoreIntent & { contentHash: string };
export type AppRemixSource =
  | { appId: string; expectedSource?: AppRemixStorePin }
  | AppRemixStorePin;

export type AppViewState = "installed" | "failed" | "broken" | "installing" | "uninstalling";
export type RomeAppRuntimeStatus = "active" | "disabled" | "failed";
export type AppAccessMode = "private" | "public" | "cloud-email";
export type AppOrigin = "builtin" | "appstore" | "local";

export interface AppArtifactSummary {
  name: string;
  description: string;
  loadError?: string;
}

export interface AppArtifactDetails {
  agents: AppArtifactSummary[];
  actions: AppArtifactSummary[];
  skills: AppArtifactSummary[];
  hooks: AppArtifactSummary[];
}

export interface SuggestedChannelBinding {
  channel: "discord" | "telegram" | "whatsapp" | "wechat" | "webchat" | "feishu";
  agent: string;
  reason?: string;
}

export interface InstalledAppCard {
  id: string;
  version: string;
  description: string;
  displayName: string;
  status: RomeAppRuntimeStatus;
  phase: AppViewState;
  error?: string;
  hasFrontend: boolean;
  href: string | null;
  fullHref: string | null;
  acceptsSharedText?: boolean;
  capabilities: string[];
  capabilityDetails: AppArtifactDetails;
  isEnabled: boolean;
  canToggle: boolean;
  canUninstall: boolean;
  includeSource?: boolean;
  hideInLauncher?: boolean;
  isInLauncher: boolean;
  canRemix: boolean;
  canPin: boolean;
  canPublish: boolean;
  accessMode: AppAccessMode;
  isPublic: boolean;
  cloudAllowedEmails: string[];
  visitorChat?: boolean;
  canManagePublicAccess: boolean;
  source: SpecSource;
  projectPath: string | null;
  origin: AppOrigin;
  installedAt?: string | null;
  iconUrl: string | null;
  markUrl?: string;
  suggestedChannelBindings?: SuggestedChannelBinding[];
}

export interface AppReadmeResponse {
  appId: string;
  readme: string | null;
}

export interface UpgradeCandidate {
  appId: string;
  installedVersion: string;
  availableVersion: string;
  source: SpecSource;
}

export interface UpgradeTarget {
  app: InstalledAppCard;
  candidate: UpgradeCandidate;
}

export interface AppLifecycle {
  canWrite: boolean;
  lifecycleBusy: boolean;
  accessBusy: boolean;
  bulkUpgradePending: boolean;
  isAppActing: (id: string) => boolean;
  actingLabelFor: (app: InstalledAppCard) => string | null;
  freshCandidate: (app: InstalledAppCard) => UpgradeCandidate | undefined;
  upgradeTargets: UpgradeTarget[];
  toggle: (app: InstalledAppCard) => void;
  upgrade: (app: InstalledAppCard) => void;
  upgradeAll: () => void;
  requestUninstall: (app: InstalledAppCard, purge: boolean) => void;
  requestPublish: (app: InstalledAppCard) => void;
  requestAccess: (app: InstalledAppCard) => void;
  chatWithApp: (app: InstalledAppCard) => void;
  dialogs: ReactNode;
}

export function canChatWithApp(app: InstalledAppCard): boolean {
  return app.hasFrontend && app.href !== null;
}

export interface AppNavItem {
  id: string;
  labelKey: string;
  href: string;
  Icon: ComponentType<{ className?: string; "aria-hidden"?: boolean }>;
  aliases?: readonly string[];
}

export const APP_NAV: readonly AppNavItem[] = [
  { ...SHELL_APP_NAV.chat, href: "/" },
  { ...SHELL_APP_NAV.tasks, href: "/tasks" },
  { ...SHELL_APP_NAV.routines, href: "/routines" },
  { ...SHELL_APP_NAV.memory, href: "/memory" },
  { ...SHELL_APP_NAV.library, href: "/library" },
  { ...SHELL_APP_NAV.apps, href: "/apps" },
  { ...SHELL_APP_NAV.usage, href: "/usage" },
];

export function useAppLifecycle(
  _apps: InstalledAppCard[] | null,
  _options?: { checkUpdates?: boolean; probeUpdates?: boolean; onUninstalled?: (id: string) => void },
): AppLifecycle {
  const unavailable = useCallback(() => {throw new ApiError(501,"Unavailable offline","UNAVAILABLE")}, []);
  return useMemo(
    () => ({
      canWrite: false,
      lifecycleBusy: false,
      accessBusy: false,
      bulkUpgradePending: false,
      isAppActing: () => false,
      actingLabelFor: () => null,
      freshCandidate: () => undefined,
      upgradeTargets: [],
      toggle: unavailable,
      upgrade: unavailable,
      upgradeAll: unavailable,
      requestUninstall: unavailable,
      requestPublish: unavailable,
      requestAccess: unavailable,
      chatWithApp: unavailable,
      dialogs: null,
    }),
    [unavailable],
  );
}

// ── App Keys & Vault types / offline APIs ────────────────────────────────────
export interface AppKeyDto {
  name: string;
  label: string;
  updatedAt: string;
  overridden: boolean;
}

export const APP_KEY_MAX_NAME_LENGTH = 64;
export const APP_KEY_MAX_VALUE_LENGTH = 32768;
const APP_KEY_NAME_PATTERN = /^[A-Z][A-Z0-9_]*$/;

export function appKeyNameError(name: string): string | null {
  if (name.length === 0) return "Name is required.";
  if (name.length > APP_KEY_MAX_NAME_LENGTH) return `Name must be at most ${APP_KEY_MAX_NAME_LENGTH} characters.`;
  if (!APP_KEY_NAME_PATTERN.test(name)) {
    return "Name must start with an uppercase letter and use only uppercase letters, digits, and underscores.";
  }
  return null;
}

export interface EnvAppKey {
  name: string;
  value: string;
  source: string;
}

export interface EnvError {
  line: number;
  reason: "assignment" | "name" | "duplicate" | "quote" | "emptyValue" | "longValue";
  detail?: string;
}

export function parseAppKeysEnv(
  input: string,
  nameError: (name: string) => string | null = appKeyNameError,
): { entries: EnvAppKey[]; error?: never } | { entries?: never; error: EnvError } {
  const lines = input.replace(/\r\n?/g, "\n").split("\n");
  const entries: EnvAppKey[] = [];
  const names = new Set<string>();
  for (let index = 0; index < lines.length; index++) {
    const start = index;
    const line = lines[index].trimStart();
    if (!line || line.startsWith("#")) continue;
    const assignment = /^(?:export\s+)?([^\s=]+)\s*=\s*(.*)$/.exec(line);
    const fail = (reason: EnvError["reason"], detail?: string) => ({
      error: { line: start + 1, reason, detail },
    });
    if (!assignment) return fail("assignment");
    const [, name, raw] = assignment;
    const invalidName = nameError(name);
    if (invalidName) return fail("name", invalidName);
    if (names.has(name)) return fail("duplicate");
    let value = raw;
    const quote = raw[0];
    if (quote === '"' || quote === "'" || quote === "`") {
      let quoted = raw.slice(1);
      let end = -1;
      while (true) {
        for (let cursor = 0; cursor < quoted.length; cursor++) {
          if (quoted[cursor] === "\\" && quoted[cursor + 1] === quote) cursor++;
          else if (quoted[cursor] === quote) {
            end = cursor;
            break;
          }
        }
        if (end !== -1) break;
        index++;
        if (index >= lines.length) return fail("quote");
        quoted += `\n${lines[index]}`;
      }
      const suffix = quoted.slice(end + 1).trim();
      if (suffix && !suffix.startsWith("#")) return fail("quote");
      value = quoted.slice(0, end);
      if (quote === '"') value = value.replace(/\\n/g, "\n").replace(/\\r/g, "\r");
    } else {
      value = raw.split("#", 1)[0].trim();
    }
    if (!value) return fail("emptyValue");
    if (value.length > APP_KEY_MAX_VALUE_LENGTH) return fail("longValue");
    names.add(name);
    entries.push({ name, value, source: lines.slice(start, index + 1).join("\n") });
  }
  return { entries };
}

export const APP_KEYS_QUERY_KEY = ["app-keys"] as const;
const offlineAppKeysErr = () => new ApiError(501, "App keys unavailable offline", "UNAVAILABLE");

export async function fetchAppKeys(): Promise<AppKeyDto[]> {
  return [];
}
export async function saveAppKey(_input: { name: string; value: string; label?: string }): Promise<AppKeyDto> {
  throw offlineAppKeysErr();
}
export async function deleteAppKey(_name: string): Promise<void> {
  throw offlineAppKeysErr();
}

export interface VaultPinState {
  set: boolean;
  lockedUntil: string | null;
}
export interface VaultItem {
  name: string;
  label: string;
  description: string;
  overridden: false;
  lastUsedAt: string | null;
  grantedUntil?: string;
}
export const VAULT_PIN_PATTERN = /^\d{6}$/;
export const VAULT_NAME_PATTERN = /^[A-Z_][A-Z0-9_]{0,63}$/;
export const VAULT_QUERY_KEY = ["vault"] as const;
export const VAULT_PIN_QUERY_KEY = [...VAULT_QUERY_KEY, "pin"] as const;

export function vaultNameError(name: string): string | null {
  if (name.length === 0) return "Name is required.";
  if (!VAULT_NAME_PATTERN.test(name)) {
    return "Name must be 1 to 64 characters: uppercase letters, digits and underscores, not starting with a digit.";
  }
  return null;
}

const PIN_ERROR_CODES = ["invalid_pin", "wrong_pin", "locked", "pin_not_set", "pin_already_set"];

export class VaultError extends Error {
  constructor(
    message: string,
    readonly code: string | null,
  ) {
    super(message);
  }
  get isPinError(): boolean {
    return this.code !== null && PIN_ERROR_CODES.includes(this.code);
  }
}

export function vaultLockedText(lockedUntil: string | undefined): string {
  const clock = lockedUntil
    ? new Date(lockedUntil).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" })
    : "";
  return i18n.t("vaultPin.locked", { ns: "common", time: clock });
}

const offlineVaultErr = () => new VaultError("Vault unavailable offline", "unavailable");
export async function fetchVaultSecrets(): Promise<VaultItem[]> {
  return [];
}
export async function fetchVaultPin(): Promise<VaultPinState> {
  return { set: false, lockedUntil: null };
}
export async function saveVaultSecret(_input: {
  name: string;
  value: string;
  label?: string;
  description?: string;
  pin?: string;
}): Promise<{ overridden: boolean }> {
  throw offlineVaultErr();
}
export async function deleteVaultSecret(_name: string, _pin?: string): Promise<void> {
  throw offlineVaultErr();
}
export async function setVaultPin(_pin: string, _currentPin?: string): Promise<void> {
  throw offlineVaultErr();
}
export async function resetVault(_pin?: string): Promise<void> {
  throw offlineVaultErr();
}

// ── Listing ID & Remix pure helpers ──────────────────────────────────────────
export const LISTING_HANDLE_PATTERN = /^[a-z0-9][a-z0-9-]{0,30}[a-z0-9]$/;
export const LISTING_SLUG_PATTERN = /^[a-z0-9][a-z0-9_-]{0,62}[a-z0-9]$/;

export type ParsedListingId =
  | { scoped: true; handle: string; slug: string; id: string }
  | { scoped: false; handle: string; slug: ""; id: string };

export function parseListingId(id: string): ParsedListingId | null {
  if (id.startsWith("@")) {
    const slashIdx = id.indexOf("/");
    if (slashIdx < 0) return null;
    const handle = id.slice(1, slashIdx);
    const slug = id.slice(slashIdx + 1);
    if (!LISTING_HANDLE_PATTERN.test(handle)) return null;
    if (!LISTING_SLUG_PATTERN.test(slug)) return null;
    if (handle === slug) return null;
    return { scoped: true, handle, slug, id: `@${handle}/${slug}` };
  }
  if (!LISTING_HANDLE_PATTERN.test(id)) return null;
  return { scoped: false, handle: id, slug: "", id };
}

export const APP_REMIX_SKILL = "app-remix";
export const APP_STORE_BROWSE_URL = "";
export const APP_CHANGED_MESSAGE = "flowy:app-changed";

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function parseRemixIntent(value: unknown): AppRemixStoreIntent | null {
  if (
    !isRecord(value) ||
    Object.keys(value).length !== 2 ||
    typeof value.listingId !== "string" ||
    !parseListingId(value.listingId) ||
    typeof value.version !== "string" ||
    !/^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/.test(value.version)
  ) {
    return null;
  }
  return { listingId: value.listingId, version: value.version };
}

export function parseRemixRequest(value: unknown): AppRemixStoreIntent | null {
  if (!isRecord(value) || value.type !== "rome:remix-request" || Object.keys(value).length !== 3) {
    return null;
  }
  return parseRemixIntent({ listingId: value.listingId, version: value.version });
}

export function parseRemixSearch(search: URLSearchParams): AppRemixStoreIntent | null {
  if (search.getAll("listingId").length !== 1 || search.getAll("version").length !== 1) return null;
  return parseRemixIntent({ listingId: search.get("listingId"), version: search.get("version") });
}

export function resolveRemixListing(
  intent: AppRemixStoreIntent,
  value: unknown,
): { pin: AppRemixStorePin; name: string } | null {
  if (
    !parseRemixIntent(intent) ||
    !isRecord(value) ||
    value.available !== true ||
    !isRecord(value.listing) ||
    value.listing.id !== intent.listingId ||
    value.listing.state !== "published" ||
    (value.listing.name !== null && typeof value.listing.name !== "string") ||
    !Array.isArray(value.versions)
  ) {
    return null;
  }
  const version: unknown = value.versions.find(
    (row: unknown) => isRecord(row) && row.version === intent.version,
  );
  if (
    !isRecord(version) ||
    version.state !== "live" ||
    version.sourceAvailable !== true ||
    typeof version.contentHash !== "string" ||
    !/^[a-f0-9]{64}$/i.test(version.contentHash)
  ) {
    return null;
  }
  return {
    pin: { ...intent, contentHash: version.contentHash.toLowerCase() },
    name: value.listing.name ?? intent.listingId,
  };
}

export function remixSourceDraft(source: AppRemixStoreIntent, t: TFunction<"apps">): string {
  return t("remixStore.prompt", { app: source.listingId, version: source.version });
}

// ── Hooks & offline utilities ────────────────────────────────────────────────
export function useAppsList(_options?: { enabled?: boolean; refetchInterval?: number | false }) {
  const [apps] = useState<InstalledAppCard[]>([]);
  return {
    apps,
    data: apps,
    awaitsFirst: false,
    isLoading: false,
    isPending: false,
    isError: false,
    error: null as Error | null,
    refetch: async () => ({ data: apps }),
  };
}

export function useInvalidateApps() {
  const cache=useQueryClient();
  return useMemo(
    () => ({
      list: () => cache.invalidateQueries({ queryKey:["apps"], refetchType:"none" }),
      updates: () => cache.invalidateQueries({ queryKey:["app-updates"], refetchType:"none" }),
    }),
    [cache],
  );
}

export function useStoreListingVersion(
  _listingId: string | null,
  _versionOrOptions?: string | { enabled?: boolean } | null,
) {
  return {
    published: false,
    version: null as string | null,
    data: null as unknown,
    isLoading: false,
    isPending: false,
    isError: false,
    error: null as Error | null,
  };
}

export function useAppCatalogEvents(
  _appId?: string,
  _enabled?: boolean,
  _onChange?: () => void,
): void {}

export function useSidebarPins() {
  const [pinnedIds] = useState<Set<string>>(() => new Set());
  return {
    pins: [] as Array<{ type: "app" | "builtin"; id: string }>,
    pinnedAppIds: pinnedIds,
    isPinned: (_type: "app" | "builtin", _id: string) => false,
    togglePin: async (_type: "app" | "builtin", _id: string) => { throw new ApiError(501, "Unavailable offline", "UNAVAILABLE"); },
    pin: async (_type: "app" | "builtin", _id: string) => { throw new ApiError(501, "Unavailable offline", "UNAVAILABLE"); },
    unpin: async (_type: "app" | "builtin", _id: string) => { throw new ApiError(501, "Unavailable offline", "UNAVAILABLE"); },
    isPending: false,
  };
}

export function useRecordAppOpened(_appId?: string | null, _enabled?: boolean): void {}

export function useDashboardIdentity() {
  return {
    data: null as
      | {
          kind: "guardian" | "member" | "visitor";
          userId: string;
          handle?: string | null;
          email?: string | null;
          displayName?: string | null;
          role?: string | null;
        }
      | null,
    isLoading: false,
  };
}

export function inIosAppWebView(_ua?: string): boolean {
  return false;
}

export function useDocumentTitle(_title?: string | (string | null | undefined)[] | null, _scope?: string): void {}

export function useRememberedCount(_key: string, _actual: number | undefined, fallback = 3): number {
  return _actual ?? fallback;
}

export function getActiveLocale(): string {
  return i18n.resolvedLanguage ?? i18n.language ?? "en";
}

export function getApiErrorMessage(error: unknown, fallback: string): string {
  if (error instanceof Error && error.message) return error.message;
  return fallback;
}

export function useOpenAppChat() {
  return useCallback(
    async (_appId: string, _nameOrOptions?: string | Record<string, unknown>, _extra?: unknown) => {
      throw new ApiError(501, "App chat unavailable offline", "UNAVAILABLE");
    },
    [],
  );
}

export function appManifestReadQuery(appId: string, mode?: string, splat?: string) {
  return {
    queryKey: ["app-manifest", appId, mode ?? "full", splat ?? ""] as const,
    queryFn: async (): Promise<{ ok: boolean; status: number; body: unknown }> => ({
      ok: false,
      status: 501,
      body: { error: "App manifest unavailable offline" },
    }),
    enabled: false,
  };
}

export function awaitsFirstRead(query: { isPending?: boolean; data?: unknown }): boolean {
  return Boolean(query.isPending) && query.data === undefined;
}

export function serverRenderedName(_pathname?: string): string | null {
  return null;
}

export async function addAppToDesktop(_app: InstalledAppCard, _arg2?: unknown, _arg3?: unknown): Promise<void> { throw new ApiError(501, "Unavailable offline", "UNAVAILABLE"); }
export async function assignShareShortcut(_app: InstalledAppCard, _arg2?: unknown, _arg3?: unknown): Promise<void> { throw new ApiError(501, "Unavailable offline", "UNAVAILABLE"); }
export function desktopApps(): null {
  return null;
}
export function desktopShareShortcut(): null {
  return null;
}
export async function beginVisitorLogin(_returnTo?: string): Promise<{ ok: boolean; reason?: string }> {
  return { ok: false, reason: "offline" };
}

export async function offlineStoreRequest(
  _path: string,
  _options?: { method?: string; body?: string; signal?: AbortSignal },
): Promise<{ ok: boolean; status: number; json: () => Promise<unknown> }> {
  return {
    ok: false,
    status: 501,
    json: async () => ({ error: "App Store unavailable offline" }),
  };
}
