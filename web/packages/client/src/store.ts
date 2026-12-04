/**
 * `store` sub-client: the Agent Store lifecycle as one state machine over the
 * flat protocol methods.
 *
 * `AppServerClient`'s top-level methods mirror the wire one-to-one
 * (`runInstall`, `uninstallInstall`, `disableInstall`, ...). That is the right
 * shape for a projection layer and the wrong shape for the question a caller
 * actually has — "install this store item and tell me when it is usable". This
 * class answers that question **without inventing any wire method**: everything
 * below composes methods the protocol already has.
 *
 * Two rules it keeps:
 *
 * - **It never reports a state the server did not report.** Per-component
 *   detail is passed through verbatim, and the readiness verdict is a *separate*
 *   field, so "the server failed a component" and "the client gave up waiting"
 *   can never be confused for one another.
 * - **It never hides a documented asymmetry.** A connector is registered
 *   *disabled* (the installer's documented default), so `waitForReady` switches
 *   it on before probing; and a connector that needs authorization returns
 *   immediately with `authorization_required` rather than burning the timeout.
 */

import type {
  AgentDetail,
  ConnectorProbeResult,
  ConnectorStatusView,
  InstallComponent,
  InstallOutcome,
  InstallStatus,
  ResourceManifest,
  SkillSummary,
  StoreCategories,
  StoreInstallResult,
  StoreItem,
  StoreItemKind,
  StoreList,
  TeamDetail,
} from "@flowy-agent-store/protocol";

import {
  matchStoreItem,
  splitStoreQuery,
  storeMatchRank,
  type StoreMatch,
  type StoreSearchOptions,
} from "./store-search";

/** Why a `waitForReady` check ended without every component being usable. */
export type StoreReadyIssue =
  /** The host never reported the component ready inside the timeout. */
  | "ready_timeout"
  /** A connector needs the OAuth browser flow; the caller must drive it. */
  | "authorization_required";

/** Branchable client-side failures. Server-side failures arrive as outcomes. */
export type StoreErrorCode =
  | "not_installed"
  | "item_blocked"
  | "aborted";

export class StoreError extends Error {
  constructor(
    readonly code: StoreErrorCode,
    message: string,
  ) {
    super(message);
    this.name = "StoreError";
  }
}

export interface InstallOptions {
  /**
   * Wait until every component is actually usable before resolving.
   *
   * Defaults to `true` because a resolved `install()` that is not yet usable is
   * the single most misleading thing this surface could do: a skill is usable
   * as soon as it is copied, but a connector is not usable until the server has
   * been switched on and probed.
   */
  waitForReady?: boolean;
  /** Readiness budget. Defaults to `StoreClientOptions.readyTimeoutMs`. */
  timeoutMs?: number;
  signal?: AbortSignal;
}

export interface UninstallOptions {
  /** Narrow the release to these component ids (default: every installed one). */
  componentIds?: string[];
}

export interface SetEnabledOptions {
  /** Narrow the state change to these component ids (default: all installed). */
  componentIds?: string[];
}

export interface StoreClientOptions {
  /** Default readiness budget in ms. */
  readyTimeoutMs?: number;
  /** First readiness poll interval in ms; doubles up to `readyPollMaxMs`. */
  readyPollMs?: number;
  readyPollMaxMs?: number;
  /**
   * Minimum gap between two *real probes* of the same connector while waiting
   * for readiness, in ms. Defaults to `DEFAULT_READY_PROBE_MS`.
   *
   * A connector's readiness cannot be read: the status is derived from the last
   * probe, so someone has to run one — but a probe is a real connection
   * (`initialize` + `tools/list`) that also resolves the stored token, which
   * means a refresh request when that token is near expiry, plus one more on a
   * 401. Probing once per poll (the poll starts at `readyPollMs` = 400ms) turned
   * a 30s readiness budget into ~10 connections and up to ~20 token requests
   * against the connector's authorization server — with nobody having asked for
   * anything. Between probes the loop reads the (free, local) status instead.
   */
  readyProbeMs?: number;
}

export interface StoreOperationOutcome {
  /** The snapshot the operation acted on; `null` when nothing was imported. */
  snapshotId: string | null;
  /** The server reported there was nothing to do. */
  reused: boolean;
  /**
   * The host's own count of components it installed, when the verb reports one.
   *
   * Absent means "this verb does not say", never "it installed nothing" — the
   * same rule [`StoreOperationOutcome.warnings`] follows. `install()` /
   * `update()` pass it through; the uninstall / enable / disable projections
   * carry no such number.
   */
  installedCount?: number;
  /**
   * The server's per-component detail, verbatim. Empty on a host that predates
   * `outcomes` — treat that as "no detail available", never as "nothing ran".
   */
  components: InstallOutcome[];
  /** Every reported component reached the requested state. */
  ok: boolean;
  /**
   * The server's own failure lines, verbatim.
   *
   * `ok: false` alone is not an answer: the host explains *why* (a digest
   * conflict means the market changed content without raising the version; a
   * `preset_update_failed` names the component). Dropping these is what made a
   * refused import unexplainable in the UI (`18` §11 D10), so they are carried
   * rather than folded into `ok`.
   */
  errors: string[];
  /** The server's non-fatal notes, verbatim (e.g. a component left disabled). */
  warnings: string[];
  /**
   * `undefined` when readiness was not checked. `true` when every component is
   * usable now; `false` when it is not (see `readyIssue`).
   */
  ready?: boolean;
  readyIssue?: StoreReadyIssue;
  /** The component that needs attention, when `readyIssue` is set. */
  readyComponentId?: string;
  /** `update()` only: the version that was installed before this call. */
  fromVersion?: string;
  /** `update()` only: the version now installed. */
  toVersion?: string;
  /**
   * `update()` only: how many components of the replaced snapshot were actually
   * released. `0` means the previous installation was not touched — an update
   * that failed, or a no-op.
   */
  releasedCount?: number;
  /**
   * Where the installed bytes now are (`store/resources`, doc 53 §3.3), when the
   * host wires the manifest seam. Absent means "this host does not publish it" —
   * never "the install produced nothing"; pass `snapshotId` to
   * {@link StoreClient.resources} to ask explicitly.
   */
  resources?: ResourceManifest;
}

/**
 * The slice of `AppServerClient` this layer orchestrates.
 *
 * Declared structurally rather than imported so this module does not depend on
 * the client that owns it (the client imports this one). It also documents the
 * exact surface the store layer is allowed to lean on.
 */
export interface StoreHost {
  /**
   * Root URL of the App Server (e.g. `http://127.0.0.1:54211`). Used only to
   * absolutize a relative `avatar_url`; an absolute market `icon_url` needs no
   * base. Optional so a structural fake host remains valid.
   */
  readonly baseUrl?: string;
  listStore(): Promise<StoreList>;
  listStoreCategories(): Promise<StoreCategories>;
  installStoreEntry(marketplaceId: string, entryName: string): Promise<StoreInstallResult>;
  updateStoreEntry(marketplaceId: string, entryName: string): Promise<StoreInstallResult>;
  getInstallStatus(snapshotId: string): Promise<InstallStatus>;
  disableInstall(snapshotId: string, componentIds: string[]): Promise<InstallStatus>;
  enableInstall(snapshotId: string, componentIds: string[]): Promise<InstallStatus>;
  uninstallInstall(snapshotId: string, componentIds: string[]): Promise<InstallStatus>;
  /**
   * Resolved local view of an installed snapshot (`store/resources`, doc `53`
   * §3.3). Paths, not bytes: a caller that runs its own agent reads the
   * installed resources in place instead of downloading a second copy.
   */
  resources(snapshotId: string): Promise<ResourceManifest>;
  readonly skills: { list(): Promise<SkillSummary[]> };
  readonly agents: { get(id: string): Promise<AgentDetail> };
  readonly teams: { get(id: string): Promise<TeamDetail> };
  readonly connectors: {
    status(id: string): Promise<ConnectorStatusView>;
    test(id: string): Promise<ConnectorProbeResult>;
  };
}

const DEFAULT_READY_TIMEOUT_MS = 30_000;
const DEFAULT_READY_POLL_MS = 400;
const DEFAULT_READY_POLL_MAX_MS = 4_000;
const DEFAULT_READY_PROBE_MS = 5_000;

function abortableDelay(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) {
      reject(new StoreError("aborted", "the operation was aborted"));
      return;
    }
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      reject(new StoreError("aborted", "the operation was aborted"));
    };
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

/** How one component's readiness check came out. */
type ReadinessVerdict =
  | { ready: true }
  /** `terminal` means polling cannot help — report the issue now. */
  | { ready: false; terminal?: StoreReadyIssue; detail?: string };

export class StoreClient {
  private readonly readyTimeoutMs: number;
  private readonly readyPollMs: number;
  private readonly readyPollMaxMs: number;
  private readonly readyProbeMs: number;

  constructor(
    private readonly host: StoreHost,
    options: StoreClientOptions = {},
  ) {
    this.readyTimeoutMs = options.readyTimeoutMs ?? DEFAULT_READY_TIMEOUT_MS;
    this.readyPollMs = options.readyPollMs ?? DEFAULT_READY_POLL_MS;
    this.readyPollMaxMs = options.readyPollMaxMs ?? DEFAULT_READY_POLL_MAX_MS;
    this.readyProbeMs = options.readyProbeMs ?? DEFAULT_READY_PROBE_MS;
  }

  /** Every item across enabled marketplaces, with install state. */
  async list(): Promise<StoreItem[]> {
    const store = await this.host.listStore();
    return store.items;
  }

  /**
   * Resolve an item's display avatar to an absolute URL.
   *
   * Since `fp-20` an `index` market declares an absolute `icon_url`; older
   * markets expose the relative host asset route. The helper returns whichever
   * applies, and `null` when the item has no avatar or a relative URL is given
   * without a known {@link StoreHost.baseUrl}.
   */
  avatarUrl(item: Pick<StoreItem, "icon_url" | "avatar_url">): string | null {
    const declared = item.icon_url ?? item.avatar_url;
    if (!declared) return null;
    if (/^https?:\/\//i.test(declared)) return declared;
    if (!this.host.baseUrl) return null;
    return `${this.host.baseUrl.replace(/\/+$/, "")}/${declared.replace(/^\/+/, "")}`;
  }

  /**
   * Category dictionary + market tag vocabulary (doc `43`) — the filter-bar
   * material. Empty `items` means no market declares a dictionary; the raw
   * `category_id` on an item stays usable regardless.
   */
  async categories(): Promise<StoreCategories> {
    return this.host.listStoreCategories();
  }

  /**
   * Case-insensitive, whitespace-split term search over the fields a user can
   * see (`store-search.ts` owns the field table and the semantics).
   *
   * Every term must match somewhere in the entry (AND); a single-term query
   * behaves exactly as the old substring scan did. Results are ordered by
   * relevance bucket — name hits first, long-description hits last — and keep
   * catalogue order within a bucket.
   */
  async search(query: string, filter: { kind?: StoreItemKind } = {}): Promise<StoreItem[]> {
    const matches = await this.searchWithHits(query, filter);
    return matches.map((match) => match.item);
  }

  /**
   * Same matching as {@link search}, plus where each hit landed.
   *
   * A caller that highlights results must not re-derive the field list: it would
   * drift from this one. Pass the UI language so `offLanguage` can tell you when
   * the matched text belongs to the *other* language (the rendered label then
   * contains nothing to highlight).
   */
  async searchWithHits(query: string, options: StoreSearchOptions = {}): Promise<StoreMatch[]> {
    const items = options.items ?? (await this.list());
    const matches: StoreMatch[] = [];
    for (const item of items) {
      if (options.kind && item.kind !== options.kind) continue;
      if (options.installedOnly && !item.installed) continue;
      const match = matchStoreItem(item, query, { lang: options.lang });
      if (match) matches.push(match);
    }
    if (splitStoreQuery(query).length === 0) return matches;
    // `sort` is stable, so entries in the same bucket keep catalogue order.
    return matches.sort((a, b) => storeMatchRank(a) - storeMatchRank(b));
  }

  /**
   * Search restricted to installed entries.
   *
   * A thin wrapper rather than a `search()` flag: "what is it" and "how far does
   * it reach" stay separate questions, and one call is issued either way.
   */
  async searchInstalled(query: string, options: Omit<StoreSearchOptions, "installedOnly"> = {}): Promise<StoreItem[]> {
    const matches = await this.searchWithHits(query, { ...options, installedOnly: true });
    return matches.map((match) => match.item);
  }

  /**
   * The catalogue plus its completeness flag.
   *
   * `marketsPending` is the host saying "the builtin markets are still
   * registering, this list may be short". {@link list} returns the items only,
   * so a caller that searched immediately after startup could not tell "no such
   * entry" from "not loaded yet" — this is the read that can.
   */
  async listStatus(): Promise<{ items: StoreItem[]; marketsPending: boolean }> {
    const store = await this.host.listStore();
    return { items: store.items, marketsPending: store.markets_pending === true };
  }

  /** Items currently installed on this host. */
  async installed(): Promise<StoreItem[]> {
    const items = await this.list();
    return items.filter((item) => item.installed);
  }

  /**
   * Where the bytes of an installed snapshot already are (`store/resources`,
   * doc `53` §3.3).
   *
   * The manifest carries no file content. `root` is the immutable snapshot
   * directory on this host and every other path is relative to it, so a caller
   * that runs its own agent can read `skills/<slug>/SKILL.md`, personas and
   * plugin assets directly — no `skill/files` round trip, no second copy.
   *
   * The view only exists while the snapshot is installed: uninstalling it makes
   * this throw the protocol's `not_found`.
   */
  async resources(snapshotId: string): Promise<ResourceManifest> {
    return this.host.resources(snapshotId);
  }

  /**
   * The installed item that owns a given connector, or `null` when none does.
   *
   * A store item carries no field for the connector it installed — its
   * `entry_name` is the *market's* name (real example: the entry
   * `fenbi-baokao-decision` installs a server called `fenbi_mcp`), so a caller
   * holding an id from `connectors.list()` cannot reach the `StoreItem` that
   * `setEnabled()` / `uninstall()` require. `search()` cannot bridge that
   * either: it is a substring scan over catalogue text, and the runtime name is
   * not in it. This is the link, walked through the snapshot each installed item
   * already points at.
   *
   * Both identifiers a caller may hold are accepted: the connector's own `id`
   * (`connector/get`) and its `name` (`fenbi_mcp` — the MCP row's name and the
   * tool namespace's middle segment). Matching is exact; call `list()`/`search()`
   * when the question is "which catalogue entries mention X".
   */
  async findByConnector(connectorId: string): Promise<StoreItem | null> {
    const needle = connectorId.trim();
    if (!needle) return null;
    for (const item of await this.installed()) {
      const snapshotId = item.snapshot_id;
      if (!snapshotId) continue;
      const status = await this.host.getInstallStatus(snapshotId);
      const ownsConnector = status.components.some(
        (component) =>
          component.kind === "connector" &&
          (component.name === needle || component.id === needle),
      );
      if (ownsConnector) return item;
    }
    return null;
  }

  /**
   * The connector catalogue entries an item depends on (doc `52`).
   *
   * `StoreItem.required_connectors` names connector **entry** names, not MCP
   * server names — the two differ in practice (the entry
   * `fenbi-baokao-decision` installs a server called `fenbi_mcp`), and install
   * state only exists per entry. So this is an exact `entry_name` match over
   * items of kind `connector`, across every loaded market; the skill market and
   * the connector market are separate, which is why the lookup is not scoped to
   * the item's own marketplace.
   *
   * Order follows the declaration. A name the catalogue does not resolve (the
   * connector market is not synced yet) is skipped instead of throwing: the
   * dependency is a display/route fact, and a partial answer beats an error.
   *
   * Pass `items` to reuse one {@link list} result — a caller rendering the whole
   * skill catalogue must not issue one request per item.
   */
  async dependencies(item: StoreItem, items?: StoreItem[]): Promise<StoreItem[]> {
    const declared = item.required_connectors ?? [];
    if (declared.length === 0) return [];
    const catalogue = items ?? (await this.list());
    const byEntryName = new Map(
      catalogue
        .filter((candidate) => candidate.kind === "connector")
        .map((candidate) => [candidate.entry_name, candidate] as const),
    );
    return declared
      .map((name) => byEntryName.get(name))
      .filter((candidate): candidate is StoreItem => candidate !== undefined);
  }

  /**
   * Installed items whose marketplace offers a different version.
   *
   * Both conditions matter: `update_available` is computed from the imported
   * snapshot even when nothing is installed, so filtering on it alone would
   * report an "update" for an entry the user has never installed.
   */
  async checkUpdates(): Promise<StoreItem[]> {
    const items = await this.list();
    return items.filter((item) => item.installed && item.update_available);
  }

  /**
   * What a caller can offer for an item's pending update.
   *
   * `"none"` means there is nothing to do; `"update"` means the entry is
   * installed at a different version and `update()` is the action that lands it
   * (`store/update-entry`, `36` D3); `"unknown"` is returned rather than
   * guessing when the item carries no snapshot to replace.
   */
  updateHint(item: StoreItem): "none" | "update" | "unknown" {
    if (!item.installed || !item.update_available) return "none";
    return item.snapshot_id ? "update" : "unknown";
  }

  /**
   * Upgrade an installed item to the version its marketplace advertises.
   *
   * The host does the ordering: new version installed first, previous one
   * released only when that succeeded. So a failure resolves `ok: false` with
   * the previous installation still in place (`releasedCount === 0`) — the
   * caller never has to reason about a half-upgraded item.
   *
   * Refuses before the round trip when there is nothing to replace: an item that
   * is not installed (`not_installed`) or is already current is not a failure of
   * *this* call, and `updateHint()` is the way to ask first.
   */
  async update(item: StoreItem, options: InstallOptions = {}): Promise<StoreOperationOutcome> {
    this.assertUsable(item, options.signal);
    this.requireSnapshot(item);
    const result = await this.host.updateStoreEntry(item.marketplace_id, item.entry_name);
    const components = result.outcomes ?? [];
    const outcome: StoreOperationOutcome = {
      snapshotId: result.snapshot_id,
      reused: result.reused,
      components,
      ok: result.errors.length === 0 && components.every((component) => component.ok),
      errors: result.errors,
      warnings: result.warnings,
      installedCount: result.installed_count,
      fromVersion: result.previous_version ?? undefined,
      toVersion: result.version,
      releasedCount: result.released_count ?? 0,
      ...(result.resources ? { resources: result.resources } : {}),
    };
    if (options.waitForReady === false) return outcome;
    return this.awaitReady(outcome, options);
  }

  /**
   * Import (when needed) and install one store item, then wait until it is
   * usable.
   */
  async install(item: StoreItem, options: InstallOptions = {}): Promise<StoreOperationOutcome> {
    this.assertUsable(item, options.signal);
    const result = await this.host.installStoreEntry(item.marketplace_id, item.entry_name);
    const components = result.outcomes ?? [];
    const outcome: StoreOperationOutcome = {
      snapshotId: result.snapshot_id,
      reused: result.reused,
      components,
      ok: result.errors.length === 0 && components.every((component) => component.ok),
      errors: result.errors,
      warnings: result.warnings,
      installedCount: result.installed_count,
      ...(result.resources ? { resources: result.resources } : {}),
    };
    if (options.waitForReady === false) return outcome;
    return this.awaitReady(outcome, options);
  }

  /**
   * Release an item's runtime artifacts and clear its install record.
   *
   * The server only clears the record for components it actually released, so a
   * partial failure leaves `ok: false` with the failing component named — and
   * the item stays installed, which is what makes a retry meaningful.
   */
  async uninstall(item: StoreItem, options: UninstallOptions = {}): Promise<StoreOperationOutcome> {
    const snapshotId = this.requireSnapshot(item);
    const componentIds = options.componentIds ?? (await this.installedComponentIds(snapshotId));
    if (componentIds.length === 0) {
      return { snapshotId, reused: true, components: [], ok: true, errors: [], warnings: [] };
    }
    const status = await this.host.uninstallInstall(snapshotId, componentIds);
    return this.outcomeFromStatus(snapshotId, status, false);
  }

  /**
   * Switch an item's components on or off.
   *
   * Idempotent: the server sets the state it is asked for instead of toggling.
   * A skill reports `skill_disable_flag_only` because the skill corpus has no
   * enable state — that code is passed through, not swallowed, so a caller can
   * tell "switched off" from "marked in the catalogue".
   */
  async setEnabled(
    item: StoreItem,
    enabled: boolean,
    options: SetEnabledOptions = {},
  ): Promise<StoreOperationOutcome> {
    const snapshotId = this.requireSnapshot(item);
    const componentIds = options.componentIds ?? (await this.installedComponentIds(snapshotId));
    if (componentIds.length === 0) {
      return { snapshotId, reused: true, components: [], ok: true, errors: [], warnings: [] };
    }
    const status = enabled
      ? await this.host.enableInstall(snapshotId, componentIds)
      : await this.host.disableInstall(snapshotId, componentIds);
    return this.outcomeFromStatus(snapshotId, status, false);
  }

  private assertUsable(item: StoreItem, signal?: AbortSignal): void {
    if (signal?.aborted) {
      throw new StoreError("aborted", "the operation was aborted before it started");
    }
    if (item.blocked_reason) {
      // The server refuses this entry too (`02` §11.1); failing here with the
      // reason is the same answer, sooner, and without a round trip.
      throw new StoreError("item_blocked", item.blocked_reason);
    }
  }

  private requireSnapshot(item: StoreItem): string {
    const snapshotId = item.snapshot_id;
    if (!snapshotId) {
      throw new StoreError(
        "not_installed",
        `store item ${item.id} has no imported snapshot to act on`,
      );
    }
    return snapshotId;
  }

  private async installedComponentIds(snapshotId: string): Promise<string[]> {
    const status = await this.host.getInstallStatus(snapshotId);
    return status.components
      .filter((component) => component.state !== "not-installed")
      .map((component) => component.id);
  }

  private outcomeFromStatus(
    snapshotId: string,
    status: InstallStatus,
    reused: boolean,
  ): StoreOperationOutcome {
    const components = status.outcomes ?? [];
    const errors = status.errors ?? [];
    return {
      snapshotId,
      reused,
      components,
      // A host that predates `outcomes`/`errors` reports neither; with nothing
      // to contradict it, the call succeeded.
      ok: errors.length === 0 && components.every((component) => component.ok),
      errors,
      // `AppServerInstallStatus` (uninstall / disable / enable) carries no
      // `warnings`: those verbs have none to report, so an empty list here means
      // "this verb does not say", not "the host reported none".
      warnings: [],
    };
  }

  /**
   * Poll until every component of the snapshot is usable.
   *
   * A timeout does **not** discard the install: the caller gets the successful
   * install plus `ready: false` and `readyIssue: "ready_timeout"`, so a slow
   * connector never turns into "the install failed".
   */
  private async awaitReady(
    outcome: StoreOperationOutcome,
    options: InstallOptions,
  ): Promise<StoreOperationOutcome> {
    const snapshotId = outcome.snapshotId;
    if (!snapshotId) return outcome;

    // A connector is registered disabled, so asking whether it is ready before
    // switching it on would always time out. `install/enable` is idempotent.
    const status = await this.host.getInstallStatus(snapshotId);
    const connectors = status.components.filter(
      (component) => component.kind === "connector" && component.state !== "not-installed",
    );
    if (connectors.length > 0) {
      await this.host.enableInstall(
        snapshotId,
        connectors.map((component) => component.id),
      );
    }

    const deadline = Date.now() + (options.timeoutMs ?? this.readyTimeoutMs);
    let interval = this.readyPollMs;
    // The first round always probes (nothing is known yet); after that a
    // connector is re-probed at most once per `readyProbeMs`.
    let nextProbeAt = 0;
    let last: InstallComponent[] = status.components;
    for (;;) {
      const now = Date.now();
      const allowProbe = now >= nextProbeAt;
      if (allowProbe) nextProbeAt = now + this.readyProbeMs;
      const verdicts = await Promise.all(
        last
          .filter((component) => component.state !== "not-installed")
          .map(async (component) => ({
            component,
            verdict: await this.readiness(component, allowProbe),
          })),
      );
      const blocked = verdicts.find((entry) => !entry.verdict.ready);
      if (!blocked) {
        return { ...outcome, ready: true };
      }
      if (!blocked.verdict.ready && blocked.verdict.terminal) {
        return {
          ...outcome,
          ready: false,
          readyIssue: blocked.verdict.terminal,
          readyComponentId: blocked.component.id,
        };
      }
      if (Date.now() >= deadline) {
        return {
          ...outcome,
          ready: false,
          readyIssue: "ready_timeout",
          readyComponentId: blocked.component.id,
        };
      }
      await abortableDelay(interval, options.signal);
      interval = Math.min(interval * 2, this.readyPollMaxMs);
      last = (await this.host.getInstallStatus(snapshotId)).components;
    }
  }

  /**
   * Is this one component usable yet?
   *
   * Each kind answers with the narrowest read the protocol already offers. An
   * unknown kind is reported ready rather than blocking: this layer cannot judge
   * a component it does not understand, and a false timeout on a future kind
   * would be worse than passing it through.
   *
   * `allowProbe` gates the one kind whose readiness needs a real connection (a
   * connector); the other kinds answer from local reads, so the cadence does not
   * apply to them.
   */
  private async readiness(component: InstallComponent, allowProbe: boolean): Promise<ReadinessVerdict> {
    try {
      switch (component.kind) {
        case "skill": {
          const skills = await this.host.skills.list();
          return skills.some((skill) => skill.name === component.name)
            ? { ready: true }
            : { ready: false };
        }
        case "agent": {
          const agent = await this.host.agents.get(component.id);
          return agent.preset_id ? { ready: true } : { ready: false };
        }
        case "team": {
          await this.host.teams.get(component.id);
          return { ready: true };
        }
        case "connector": {
          // Polling the status alone can never *move* a connector: enabling one
          // only flips its stored flag, and the status derives from the *last
          // probe*. Someone has to run a probe, and for a caller waiting on
          // readiness that someone is us — but only every `readyProbeMs`
          // (`allowProbe`): a probe connects for real and resolves the stored
          // token, so probing per poll hammers both the connector and its
          // authorization server. Between probes the status read decides, since
          // it is a local projection of the last probe's outcome.
          if (allowProbe && (await this.host.connectors.test(component.id)).success) {
            return { ready: true };
          }
          const status = await this.host.connectors.status(component.id);
          if (status.status === "connected") return { ready: true };
          if (
            status.status === "authorization_required" ||
            status.status === "reauthorization_required"
          ) {
            // Polling cannot fix this: a human has to finish the OAuth flow.
            return { ready: false, terminal: "authorization_required" };
          }
          return { ready: false };
        }
        default:
          return { ready: true };
      }
    } catch {
      // A not-yet-visible component surfaces as a not-found; keep polling.
      return { ready: false };
    }
  }
}
