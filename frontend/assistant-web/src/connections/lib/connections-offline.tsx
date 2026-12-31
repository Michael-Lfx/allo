import { useEffect, useRef, type RefObject } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { AlertTriangle, cn } from "@flowy/design-system";
import { fetchJson } from "../../lib/fetch-json";

// ── Shared connection & setup types ──────────────────────────────────────────
export const CONNECTIONS_REFRESH_INTERVAL_MS = 30_000;
export const INSTALLATIONS_UNKNOWN_REFRESH_INTERVAL_MS = 500;
export const INSTALLATIONS_UNKNOWN_RETRY_WINDOW_MS = 30_000;
export const MAIN_AGENT_ID = "core:main";
export const DIRECT_MESSAGES = "direct";

export type AccountLink = "own_account" | "delegate";
export type GrantState = "unauthorized" | "authorized" | "degraded";
export type ConnectionState = "working" | "broken";
export type Capability = "chat" | "act" | "watch";
export type BrokenReason = "access-refused" | "account-unknown" | "permission-missing";
export type FinishesOn = "web" | "computer";
export type ConnectStart = { start: string } | { unavailable: string };
export type AccountValue = { platform: string; id: string };

export interface CapabilityDegradation {
  reason: string;
  retryAt?: string;
}

export type CapabilityStatus =
  | { state: "unlocked"; degradation?: CapabilityDegradation }
  | { state: "needs-auth"; missingGrants: string[] }
  | { state: "needs-subscription" }
  | { state: "unsupported" };

export interface GrantDisplay {
  displayName: string | null;
  handle: string | null;
  email: string | null;
  avatarUrl: string | null;
}

export interface ConnectHint {
  url: string | null;
  available: boolean;
  unavailableReason: string | null;
}

export interface GithubAppInstallAccount {
  login: string;
  allRepositories: boolean;
  repositories: string[] | null;
  repositoryCount: number | null;
  organization?: boolean;
  settingsUrl?: string | null;
  newPermissions?: string[] | null;
}

export interface GithubAppInstall {
  url: string | null;
  installations: number | null;
  accounts?: GithubAppInstallAccount[] | null;
}

export interface NotionPages {
  titles: string[];
  count: number;
  more: boolean;
}

export interface NeededSetting {
  id: string;
  params: Record<string, string>;
  text: string;
  url: string | null;
  page?: string;
}
export type Setting = NeededSetting;

export interface Community {
  id: string;
  name: string;
}

export interface ChatLink {
  url: string;
  qr?: string;
}

export interface KindAbout {
  summary?: string;
  lines: string[];
  note?: string;
}

export type ConnectionStatusState =
  | { state: "working" }
  | { state: "needs-setup"; settings: NeededSetting[] }
  | { state: "broken"; reason: BrokenReason };

export type ApiConnectionStatus = ConnectionStatusState;

export type ChatSettingField =
  | "enabled"
  | "activation.mode"
  | "activation.botMessages"
  | "activation.whenOthersMentioned"
  | "replies.placement"
  | "routing.agentName"
  | "session.reset";
export type ProviderSessionResetPolicy =
  | { mode: "none" }
  | { mode: "idle"; idleMinutes: number }
  | { mode: "daily"; atHour: number };
export interface ChatRef {
  connectionId: string;
  chatId: string;
  threadId?: string;
}
export interface ChatDescriptor extends ChatRef {
  ref: ChatRef;
  kind: "direct" | "group" | "channel" | "thread" | string;
  displayName: string;
  name?: string | null;
  title?: string | null;
  parentName?: string | null;
  containerName?: string | null;
}
export interface ChatSettings {
  enabled: boolean;
  activation: {
    mode: "mention" | "all";
    botMessages: "ignore" | "mentions" | "all";
    whenOthersMentioned: "ignore" | "respond";
  };
  replies: { placement: "thread" | "inline" };
  routing: { agentName: string | null };
  session: { reset: ProviderSessionResetPolicy };
}
export interface ChatSettingsOverrides {
  enabled?: boolean;
  activation?: Partial<ChatSettings["activation"]>;
  replies?: Partial<ChatSettings["replies"]>;
  routing?: Partial<ChatSettings["routing"]>;
  session?: { reset?: ProviderSessionResetPolicy };
}
export type PartialChatSettings = ChatSettingsOverrides;
export interface SettingsActor {
  kind: "guardian" | "member" | "system";
  id?: string;
  displayName?: string;
}
export interface ChatSettingsSnapshot {
  conversation: ChatDescriptor;
  supportedFields: readonly ChatSettingField[];
  effective: ChatSettings;
  overrides: ChatSettingsOverrides;
  inheritedFrom?: ChatRef;
  updatedAt?: string;
  updatedBy?: SettingsActor;
}
export interface ChatSettingsListItem {
  snapshot: ChatSettingsSnapshot;
  availability: "online" | "offline" | "not-connected";
  source: "live" | "known" | "configured";
}

export interface AccountEntry {
  id: string;
  name: string | null;
  handle: string | null;
  status: ConnectionStatusState;
  host?: string;
  reconnect?: ConnectStart;
  changeAddress?: ConnectStart;
  checking?: true;
  settingsToCheck?: NeededSetting[];
  chatLink?: ChatLink;
  about?: KindAbout;
  communities?: Community[];
}
export type Account = AccountEntry;

export interface KindEntry {
  kind: string;
  name: string;
  icon: { url: string | null; darkUrl?: string };
  host?: string;
  origin: "rome" | "composio";
  status: ConnectionStatusState | null;
  connect: ConnectStart | null;
  otherWays?: KindEntry[];
  finishesOn?: FinishesOn;
  accounts: AccountEntry[];
  about?: KindAbout;
}
export type Kind = KindEntry;

export interface ApiConnection {
  id: string | null;
  connectionKind: string;
  kindLabel: string;
  host?: string;
  label: string;
  state: ConnectionState | null;
  grants: Record<string, GrantState>;
  display: Record<string, GrantDisplay | null>;
  capabilities: Record<Capability, CapabilityStatus>;
  connect: ConnectHint | null;
  connectsThrough: "sign-in" | "setup";
  setups: Record<string, string>;
  chatRules?: ChatSettingField[];
  chatRuleDefaults?: ChatSettings | null;
  install?: GithubAppInstall;
  notionPages?: NotionPages;
  status: ApiConnectionStatus | null;
  checking?: true;
  channel?: string | null;
  platform?: string | null;
  account?: AccountValue | null;
  agent?: string | null;
  link?: AccountLink | null;
  accountUnknown?: boolean;
}

export interface ConnectionsView {
  kinds: KindEntry[];
  addByUrl?: { start: string };
  connections: ApiConnection[];
}

export interface AccountCodeIssued {
  code: string;
  expiresInSeconds: number;
}

export interface AccountCodeNoPerson {
  error: string;
  code: "no_person";
}

export async function offlineAccountCodeRequest(): Promise<{
  ok: boolean;
  status: number;
  json: () => Promise<unknown>;
}> {
  return {
    ok: false,
    status: 501,
    json: async () => ({ error: "Account code unavailable offline" }),
  };
}

export async function offlineConnectionsRequest(
  _path: string,
  _init?: RequestInit,
): Promise<Response> {
  return new Response(JSON.stringify({ error: "Connection action unavailable offline" }), {
    status: 501,
    headers: { "Content-Type": "application/json" },
  });
}

export interface SpaceListening {
  account: AccountValue;
  id: string;
  listening: boolean;
}

export interface ListedSpace extends SpaceListening {
  name: string | null;
}

export interface SpacesPage {
  spaces: ListedSpace[];
  complete: boolean;
}

export interface AccountSpaces {
  whole: ListedSpace | null;
  places: ListedSpace[];
  partial: boolean;
}

// ── Setup API types & offline fail-closed functions ──────────────────────────
export type SetupFormFieldOption = string | { value: string; label: string };
export interface SetupFormField {
  name: string;
  label: string;
  description?: string;
  secret: boolean;
  format?: "line" | "multiline" | "file";
  options?: SetupFormFieldOption[];
  value?: string;
}
export interface SetupViewLink {
  id?: string;
  label: string;
  url: string;
}
export interface SetupViewStep {
  text: string;
  done?: boolean;
  link?: SetupViewLink;
}
export interface SetupForm {
  id?: string;
  instructions?: string;
  steps?: SetupViewStep[];
  stepsNeeded?: boolean;
  instructionsNeeded?: boolean;
  links?: SetupViewLink[];
  fields: SetupFormField[];
  note?: string;
}
export type SetupViewBodyItem = string | { id: string; text: string };
export interface SetupView {
  id?: string;
  params?: Record<string, string>;
  title?: string;
  body?: SetupViewBodyItem[];
  links?: SetupViewLink[];
  steps?: SetupViewStep[];
  qr?: string;
  progress?: boolean;
}
export interface SetupDoneView {
  summary?: SetupView;
  connectionId?: string;
  insteadOf?: string;
}
export type SetupState =
  | { status: "awaiting-input"; form: SetupForm; error?: string; step: number }
  | { status: "awaiting-redirect"; url: string }
  | { status: "presenting"; view: SetupView }
  | { status: "done"; grant: SetupDoneView }
  | { status: "failed"; reason: string }
  | { status: "cancelled" };

export interface SetupStart {
  cid?: string;
  state: SetupState;
  reattached: boolean;
}
export type SetupStartResult = { ok: true; start: SetupStart } | { ok: false; error: string };
export interface SetupInputOutcome {
  accepted: boolean;
  reason?: string;
  state: SetupState;
}
export type SetupInputResult =
  | { ok: true; outcome: SetupInputOutcome }
  | { ok: false; error: string };

export function isTerminalSetup(state: SetupState): boolean {
  return state.status === "done" || state.status === "failed" || state.status === "cancelled";
}

export async function startSetup(
  _idOrKind: string,
  _grant: string,
  _opts?: { force?: boolean },
): Promise<SetupStartResult> {
  return { ok: false, error: "Connection setup unavailable offline." };
}

export async function startSetupAt(
  _start: string,
  _opts?: { force?: boolean; chatId?: string; address?: string; name?: string },
): Promise<SetupStartResult> {
  return { ok: false, error: "Connection setup unavailable offline." };
}

export async function getSetupState(_cid: string): Promise<SetupState | null> {
  return null;
}

export async function readSetupState(_cid: string): Promise<SetupState | null | undefined> {
  return null;
}

export async function submitSetupInput(
  _cid: string,
  _answers: Record<string, string>,
  _step: number,
): Promise<SetupInputResult> {
  return { ok: false, error: "Connection setup unavailable offline." };
}

export async function cancelSetup(_cid: string): Promise<SetupState | null> {
  return { status: "cancelled" };
}

// ── Connections API (offline fail-closed) ────────────────────────────────────
export type TeardownResult = { ok: true; warning?: string } | { ok: false; error: string };

export function connectionsRefreshInterval(
  _now: () => number = Date.now,
): (_query: unknown) => number | false {
  return () => false;
}

export async function fetchConnectionsView(_language?: string): Promise<ConnectionsView> {
  return { kinds: [], connections: [] };
}

export async function fetchConnections(): Promise<ApiConnection[]> {
  return [];
}

export async function disconnectAccount(_accountId: string): Promise<TeardownResult> {
  return { ok: false, error: "Disconnect unavailable offline." };
}

export function runningSetup(
  connections: readonly (ApiConnection | undefined)[],
): string | undefined {
  return connections.flatMap((connection) => Object.values(connection?.setups ?? {}))[0];
}

// ── Pure helpers ─────────────────────────────────────────────────────────────
export function canonicalAgent(name: string): string {
  return name.includes(":") ? name : `core:${name}`;
}

export function agentLabel(agent: string): string {
  const idx = agent.indexOf(":");
  return idx >= 0 ? agent.slice(idx + 1) : agent;
}

export function artifactLocalName(id: string): string {
  const separator = id.indexOf(":");
  return separator < 0 ? id : id.slice(separator + 1);
}

export function artifactOwnerId(id: string): string | null {
  const separator = id.indexOf(":");
  return separator < 0 ? null : id.slice(0, separator);
}

export function hostOfAddress(address: string): string | null {
  const url = /^[a-z][a-z\d+.-]*:\/\//i.test(address) ? address : `https://${address}`;
  try {
    return new URL(url).host || null;
  } catch {
    return null;
  }
}

export const isAddress = (search: string): boolean =>
  /^(https?:\/\/\S+|[^\s/:@]+\.[a-z]{2,}(:\d+)?(\/\S*)?)$/i.test(search);

export function isInternalHref(href: string | undefined): href is string {
  if (!href) return false;
  if (href.startsWith("/") && !href.startsWith("//")) return true;
  if (href.startsWith("#") || href.startsWith("?")) return true;
  if (typeof window !== "undefined") {
    try {
      const url = new URL(href, window.location.href);
      return url.origin === window.location.origin;
    } catch {
      return false;
    }
  }
  return false;
}

export function toInternalPath(href: string): string {
  if (href.startsWith("/") || href.startsWith("#") || href.startsWith("?")) return href;
  try {
    const url = new URL(href, window.location.href);
    return `${url.pathname}${url.search}${url.hash}`;
  } catch {
    return href;
  }
}

export function isElectronShell(): boolean {
  return false;
}

export interface PlatformPage {
  go(url: string): void;
  close(): void;
}

export function reservePlatformPage(): PlatformPage | null {
  return null;
}

export function openPlatformPage(_url: string, _opts?: { noReferrer?: boolean }): boolean {
  return false;
}

export async function openReservedPage(
  page: PlatformPage | null,
  link: () => Promise<string>,
): Promise<void> {
  try {
    await link();
  } finally {
    page?.close();
  }
}

// ── Account parts & connection routes ────────────────────────────────────────
export interface ReachPart {
  owner: string | null;
  chosen: "all" | { names: string[] | null; more: number | null };
}

export interface Reach {
  of: "repositories" | "pages";
  parts: ReachPart[];
  change: { url: string } | { start: string } | null;
}

export interface AccountParts {
  toDo: Setting[];
  reach: Reach | null;
  chats: boolean;
  workspace: boolean;
  agent: { id: string | null; link: AccountLink } | null;
  chatRules: boolean;
  toCheck: Setting[];
  chatLink: ChatLink | null;
}

export const hasSpaces = (connection: ApiConnection | undefined): boolean =>
  connection?.link === "own_account";

export function accountParts(
  kind: Kind,
  account: Account,
  connection: ApiConnection | undefined,
): AccountParts {
  const { status } = account;
  const broken = status.state === "broken";
  return {
    toDo: status.state === "needs-setup" ? status.settings : [],
    reach: null,
    chats: hasSpaces(connection) && connection?.agent !== null,
    workspace: !broken && kind.kind === "slack_app",
    agent:
      connection?.agent && canonicalAgent(connection.agent) !== MAIN_AGENT_ID
        ? { id: connection.agent, link: connection.link ?? "own_account" }
        : null,
    chatRules: (connection?.chatRules?.length ?? 0) > 0,
    toCheck: status.state === "needs-setup" ? [] : (account.settingsToCheck ?? []),
    chatLink: broken ? null : (account.chatLink ?? null),
  };
}

export function hasParts(parts: AccountParts): boolean {
  return (
    parts.toDo.length > 0 ||
    parts.reach !== null ||
    parts.chats ||
    parts.workspace ||
    parts.agent !== null ||
    parts.chatRules ||
    parts.toCheck.length > 0 ||
    parts.chatLink !== null
  );
}

export interface ConnectionView {
  kind: Kind;
  account: Account | null;
}

export function connectionOf(
  account: Account,
  connections: readonly ApiConnection[],
): ApiConnection | undefined {
  return connections.find((entry) => entry.id === account.id);
}

export function accountHasPage(
  kind: Kind,
  account: Account,
  connections: readonly ApiConnection[],
): boolean {
  if (kind.accounts.length < 2) return false;
  return hasParts(accountParts(kind, account, connectionOf(account, connections)));
}

export function resolveRoute(
  kinds: readonly Kind[],
  connections: readonly ApiConnection[],
  route: string,
): ConnectionView | null {
  const own = kinds.find((kind) => kind.kind === route);
  if (own) return { kind: own, account: null };
  const holding = kinds.find((kind) => (kind.otherWays ?? []).some((way) => way.kind === route));
  if (holding) return { kind: holding, account: null };
  const id = connections.find((entry) => entry.channel === route)?.id ?? route;
  for (const kind of kinds) {
    const account = kind.accounts.find((entry) => entry.id === id);
    if (account) {
      return { kind, account: accountHasPage(kind, account, connections) ? account : null };
    }
  }
  return null;
}

export function viewRoute(view: ConnectionView): string {
  return view.account ? view.account.id : view.kind.kind;
}

// ── Connection status UI helpers ─────────────────────────────────────────────
type DotTone = "success" | "attention" | "muted";
export interface ConnectionStatus {
  label: string;
  tone: DotTone;
  title?: string;
}

export function accountTitle(kind: Kind, account: Account): string {
  return account.name || account.handle || kind.name;
}

const BROKEN_WORDS: Record<BrokenReason, string> = {
  "access-refused": "signInExpired",
  "account-unknown": "accountUnknown",
  "permission-missing": "permissionMissing",
};

const DOT_TONE: Record<DotTone, string> = {
  success: "bg-success",
  attention: "bg-warning",
  muted: "border border-muted-foreground/40",
};

export function StatusDot({ tone }: { tone: DotTone }) {
  return (
    <span className={cn("inline-block size-2 shrink-0 rounded-full", DOT_TONE[tone])} aria-hidden />
  );
}

export function AttentionStatus({ account }: { account: Account }) {
  const { t } = useTranslation("settings");
  const { status, reconnect } = account;
  if (status.state === "working") return null;
  const words = status.state === "needs-setup" ? "needsSetup" : BROKEN_WORDS[status.reason];
  return (
    <span className="flex flex-col text-aux text-muted-foreground">
      <span className="flex items-center gap-2">
        <StatusDot tone="attention" />
        {t(`connections.accounts.${words}`)}
      </span>
      {status.state === "broken" && reconnect && "unavailable" in reconnect ? (
        <span>{reconnect.unavailable}</span>
      ) : null}
    </span>
  );
}

export function StatusIndicator({
  status: resolved,
  className,
}: {
  status: ConnectionStatus;
  className?: string;
}) {
  return (
    <span
      className={cn("inline-flex items-center gap-2 text-ui text-muted-foreground", className)}
      title={resolved.title}
    >
      <StatusDot tone={resolved.tone} />
      {resolved.tone === "attention" ? (
        <AlertTriangle className="size-3.5 text-warning" aria-hidden />
      ) : null}
      <span>{resolved.label}</span>
    </span>
  );
}

// ── Spaces & Team Slack offline hooks ────────────────────────────────────────
const SPACES_KEY = ["spaces"] as const;

export function spacesOf(page: SpacesPage, connection: ApiConnection): AccountSpaces {
  const { account, id } = connection;
  const spaces = page.spaces.filter((space) =>
    account
      ? space.account.id === account.id && space.account.platform === account.platform
      : space.account.id === id,
  );
  const places = spaces.filter((space) => space.id !== space.account.id);
  return {
    whole: spaces.find((space) => space.id === space.account.id) ?? null,
    places: places.sort(
      (a, b) =>
        Number(b.id === DIRECT_MESSAGES) - Number(a.id === DIRECT_MESSAGES) ||
        Number(a.listening) - Number(b.listening) ||
        (a.name ?? "").localeCompare(b.name ?? ""),
    ),
    partial: !page.complete && !spaces.some((space) => space.listening),
  };
}

export function useSpaces(_connections: readonly ApiConnection[]) {
  return useQuery<SpacesPage>({
    queryKey: SPACES_KEY,
    queryFn: async () => ({ spaces: [], complete: true }),
    enabled: false,
  });
}

export function useRereadSpaces(): () => Promise<void> {
  const client = useQueryClient();
  return () => client.invalidateQueries({ queryKey: SPACES_KEY });
}

export function useSetListening() {
  return useMutation({
    mutationFn: (change: SpaceListening) =>
      fetchJson<SpaceListening>("/api/spaces", { method: "PUT", json: change }),
  });
}

export function useTeamSlack() {
  const workspaces: Array<{
    id: string;
    accountId: string;
    installationId: string | null;
    trusted: boolean;
    teamName: string;
    accounts: Array<{ userId: string; name: string | null; avatarUrl: string | null }>;
  }> = [];
  return {
    workspaces,
    data: { workspaces },
    dataUpdatedAt: 0,
    refetch: async () => ({ data: { workspaces } }),
    isLoading: false,
    isPending: false,
    connect: async (_workspaceId?: string) => {},
    disconnect: async (_workspaceId?: string) => {},
  };
}

export function useMounted(): RefObject<boolean> {
  const mounted = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  return mounted;
}

export function useActiveLocale(): string {
  const { i18n } = useTranslation();
  return i18n.resolvedLanguage || i18n.language || "en";
}
