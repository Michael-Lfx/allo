/**
 * Typed App Server client (`@flowy-agent-store/client`).
 *
 * Transport-agnostic: all business methods go through the injected
 * `Transport` (07 §2.3). Web-only helpers (asset URLs, `/api/fs/browse`,
 * one-shot HTTP registration) live in the host app, not here.
 *
 * Connection lifecycle: transport connect → `initialize` → protocol version
 * check → `initialized` notification → ready. Business methods require a
 * ready client; the server rejects them with `not_initialized` otherwise.
 */

import { ProtocolError } from "@flowy-agent-store/protocol";
import {
  APP_SERVER_PROTOCOL_VERSION,
  type ClientCapabilities,
  type ClientInfo,
  type ImportAssetContent,
  type ImportAssetList,
  type ImportDetail,
  type ImportRequest,
  type ImportResult,
  type ImportSummary,
  type InstallRequest,
  type InstallResult,
  type InstallStatus,
  type InitializeRequest,
  type InitializeResult,
  type MarketplaceAddRequest,
  type MarketplaceDetail,
  type MarketplaceRefreshResult,
  type MarketplaceRemoveResult,
  type MarketplaceSummary,
  type MarketSettings,
  type MarketSettingsPatch,
  type ResourceManifest,
  type StoreCategories,
  type StoreInstallResult,
  type StoreList,
} from "@flowy-agent-store/protocol";
import { AgentClient } from "./agents";
import { decodeBase64 } from "./skills";
import { ConversationClient } from "./conversations";
import { ConnectorClient } from "./connectors";
import { RunClient } from "./runs";
import { SkillClient } from "./skills";
import { StoreClient, type StoreClientOptions } from "./store";
import { TeamClient } from "./teams";
import { ModelClient } from "./models";
import { WorkspaceClient } from "./workspaces";
import { type NotificationListener, type Transport } from "./transport";

export interface AppServerClientOptions {
  /** Ready-made transport (07 §2.3); the host app owns its lifecycle. */
  transport: Transport;
  client: ClientInfo;
  capabilities?: ClientCapabilities;
  /** Readiness tuning for the `store` sub-client (`store.install`). */
  store?: StoreClientOptions;
  /** Root URL used by `store.avatarUrl` to absolutize relative asset routes. */
  baseUrl?: string;
}

export class AppServerClient {
  readonly transport: Transport;
  /** Legacy preset/execution workflow client. */
  readonly runs: RunClient;
  /** Persistent presetless Nomi chat client. */
  readonly conversations: ConversationClient;
  /** Owner-scoped workspace registry client (user-chosen paths). */
  readonly workspaces: WorkspaceClient;
  /** Agent Store Skill catalog client (`skill/list`, `skill/get`). */
  readonly skills: SkillClient;
  /** Agent Store Connector catalog/status/probe/OAuth client. */
  readonly connectors: ConnectorClient;
  /** Agent Store AgentDefinition catalog client (`agent/list`, `agent/get`). */
  readonly agents: AgentClient;
  /** Agent Store Team catalog client (`team/list`, `team/get`). */
  readonly teams: TeamClient;
  /** Public model directory (`models/list`, REQ-PAR-05b). */
  readonly models: ModelClient;
  /**
   * Agent Store lifecycle as one state machine: search → install (wait until
   * usable) → enable/disable → uninstall. Composes the flat methods below; it
   * adds no wire surface.
   */
  readonly store: StoreClient;
  readonly clientInfo: ClientInfo;
  readonly capabilities?: ClientCapabilities;
  /** Root URL passed by the launcher; see `StoreHost.baseUrl`. */
  readonly baseUrl?: string;

  private initializeResult: InitializeResult | null = null;
  private notificationListeners = new Set<NotificationListener>();
  /** Transport → client notification bridge; re-armed after a transport close. */
  private unbridgeNotifications: (() => void) | null = null;

  constructor(options: AppServerClientOptions) {
    this.clientInfo = options.client;
    this.capabilities = options.capabilities;
    this.baseUrl = options.baseUrl;
    this.transport = options.transport;
    this.runs = new RunClient(this.transport);
    this.conversations = new ConversationClient(this.transport);
    this.workspaces = new WorkspaceClient(this.transport);
    this.skills = new SkillClient(this.transport);
    this.connectors = new ConnectorClient(this.transport);
    this.agents = new AgentClient(this.transport);
    this.teams = new TeamClient(this.transport);
    this.models = new ModelClient(this.transport);
    this.store = new StoreClient(this, options.store);
    this.bridgeNotifications();
  }

  /**
   * Subscribe the client-level fan-out on the transport exactly once.
   * `transport.close()` drops its listeners, so this is also called on
   * `connect()`: otherwise a reconnect would leave notifications silent.
   */
  private bridgeNotifications(): void {
    if (this.unbridgeNotifications) return;
    this.unbridgeNotifications = this.transport.onNotification((notification) => {
      for (const listener of [...this.notificationListeners]) {
        try {
          listener(notification);
        } catch {
          // listener isolation
        }
      }
    });
  }

  get ready(): boolean {
    return this.initializeResult !== null;
  }

  get initializeInfo(): InitializeResult | null {
    return this.initializeResult;
  }

  /** Connect and perform the initialize/initialized handshake. */
  async connect(): Promise<InitializeResult> {
    // A previous `close()` (or transport close) dropped the bridge; re-arm it
    // so a reconnect keeps delivering notifications instead of going silent.
    this.bridgeNotifications();
    await this.transport.connect();
    const request: InitializeRequest = {
      protocol_version: APP_SERVER_PROTOCOL_VERSION,
      client: this.clientInfo,
      capabilities: this.capabilities,
    };
    const result = await this.transport.request<InitializeResult>("initialize", request);
    if (result.protocol_version !== APP_SERVER_PROTOCOL_VERSION) {
      throw new ProtocolError(
        "version_mismatch",
        `server protocol version ${result.protocol_version} is not supported (client ${APP_SERVER_PROTOCOL_VERSION})`,
      );
    }
    this.transport.notify("initialized", {});
    this.initializeResult = result;
    return result;
  }

  onNotification(listener: NotificationListener): () => void {
    this.notificationListeners.add(listener);
    return () => {
      this.notificationListeners.delete(listener);
    };
  }

  /** Close the transport; the server revokes the connection immediately. */
  close(): void {
    this.unbridgeNotifications?.();
    this.unbridgeNotifications = null;
    this.transport.close();
    this.initializeResult = null;
    this.notificationListeners.clear();
  }

  /** Import a local CodeBuddy/WorkBuddy source directory (roadmap Phase 1). */
  async runImport(input: ImportRequest): Promise<ImportResult> {
    return this.transport.request<ImportResult>("import/run", input);
  }

  async listImports(): Promise<ImportSummary[]> {
    return this.transport.request<ImportSummary[]>("import/list", {});
  }

  /** One immutable snapshot with its standardized components. */
  async getImport(snapshotId: string): Promise<ImportDetail> {
    return this.transport.request<ImportDetail>("import/get", { snapshot_id: snapshotId });
  }

  /**
   * The plugin-level asset inventory of one snapshot (`import/assets`, doc 38):
   * the `avatars/`, `bin/` and `scripts/` files beside the skills, sorted by
   * path with a sha256 each. This is the same address space `readImportAsset`
   * accepts and an `ExpertPack.assets` names — one provider, one whitelist.
   * Check `capabilities.snapshot_assets` first.
   */
  async listImportAssets(snapshotId: string): Promise<ImportAssetList> {
    return this.transport.request<ImportAssetList>("import/assets", { snapshot_id: snapshotId });
  }

  /**
   * One plugin-level asset's bytes, over the WebSocket binding (`import/asset`,
   * doc 38). Base64 on the wire, decoded to `Uint8Array` here — the same
   * envelope `skills.readFile()` decodes. Persona text and skill bodies are
   * deliberately not reachable through this face.
   */
  async readImportAsset(snapshotId: string, path: string): Promise<Uint8Array> {
    const asset = await this.transport.request<ImportAssetContent>("import/asset", {
      snapshot_id: snapshotId,
      path,
    });
    return decodeBase64(asset.content);
  }

  /** Install a snapshot into the runtime (roadmap Phase 2). */
  async runInstall(input: InstallRequest): Promise<InstallResult> {
    return this.transport.request<InstallResult>("install/run", input);
  }

  /** Per-component installation state of a snapshot. */
  async getInstallStatus(snapshotId: string): Promise<InstallStatus> {
    return this.transport.request<InstallStatus>("install/status", { snapshot_id: snapshotId });
  }

  /**
   * Disable installed components.
   *
   * The runtime state moves with the flag — a connector's MCP server is switched
   * off, an expert's Preset is disabled — while the artifacts stay on disk. A
   * skill is the documented exception: the corpus has no enable state, so it
   * reports `skill_disable_flag_only` and the flag stays a catalogue marker.
   */
  async disableInstall(snapshotId: string, componentIds: string[]): Promise<InstallStatus> {
    return this.transport.request<InstallStatus>("install/disable", {
      snapshot_id: snapshotId,
      component_ids: componentIds,
    });
  }

  /** Re-enable previously disabled components. */
  async enableInstall(snapshotId: string, componentIds: string[]): Promise<InstallStatus> {
    return this.transport.request<InstallStatus>("install/enable", {
      snapshot_id: snapshotId,
      component_ids: componentIds,
    });
  }

  /** Uninstall: remove runtime artifacts and clear the state (snapshot kept). */
  async uninstallInstall(snapshotId: string, componentIds: string[]): Promise<InstallStatus> {
    return this.transport.request<InstallStatus>("install/uninstall", {
      snapshot_id: snapshotId,
      component_ids: componentIds,
    });
  }

  /**
   * Resolved local view of an installed snapshot (`store/resources`, doc `53`
   * §3.3): paths into the immutable snapshot, never file content.
   */
  async resources(snapshotId: string): Promise<ResourceManifest> {
    return this.transport.request<ResourceManifest>("store/resources", {
      snapshot_id: snapshotId,
    });
  }

  // --- Marketplace (roadmap Phase 2) ---------------------------------------

  /** Register a marketplace source on the trusted host. */
  async addMarketplace(input: MarketplaceAddRequest): Promise<MarketplaceSummary> {
    return this.transport.request<MarketplaceSummary>("market/add", input);
  }

  /** All active marketplaces. */
  async listMarketplaces(): Promise<MarketplaceSummary[]> {
    return this.transport.request<MarketplaceSummary[]>("market/list", {});
  }

  /** One marketplace with its discovered entries. */
  async getMarketplace(marketplaceId: string): Promise<MarketplaceDetail> {
    return this.transport.request<MarketplaceDetail>("market/get", {
      marketplace_id: marketplaceId,
    });
  }

  /** Remove a marketplace (`cascade` uninstalls snapshots installed from it). */
  async removeMarketplace(
    marketplaceId: string,
    cascade: boolean,
  ): Promise<MarketplaceRemoveResult> {
    return this.transport.request<MarketplaceRemoveResult>("market/remove", {
      marketplace_id: marketplaceId,
      cascade,
    });
  }

  /** Toggle auto-update for a marketplace. */
  async setMarketplaceAutoUpdate(
    marketplaceId: string,
    enabled: boolean,
  ): Promise<MarketplaceSummary> {
    return this.transport.request<MarketplaceSummary>("market/auto-update", {
      marketplace_id: marketplaceId,
      enabled,
    });
  }

  /** Re-fetch a marketplace source and rebuild entries when the revision changed. */
  async refreshMarketplace(
    marketplaceId: string,
  ): Promise<MarketplaceRefreshResult> {
    return this.transport.request<MarketplaceRefreshResult>("market/refresh", {
      marketplace_id: marketplaceId,
    });
  }

  /** Import one discovered marketplace entry (provenance linked). */
  async importMarketplaceEntry(
    marketplaceId: string,
    entryName: string,
  ): Promise<ImportResult> {
    return this.transport.request<ImportResult>("market/entry-import", {
      marketplace_id: marketplaceId,
      entry_name: entryName,
    });
  }

  /**
   * The host's market policy: sweep cadence, auto-upgrade kind whitelist and the
   * last sweep's reading (doc `37` §3.2).
   *
   * Host-level rather than per-market: it answers "when does the sweep run and
   * what may it touch", while {@link setMarketplaceAutoUpdate} answers "which
   * market participates".
   */
  async getMarketSettings(): Promise<MarketSettings> {
    return this.transport.request<MarketSettings>("market/settings", {});
  }

  /**
   * Update the host's market policy. An absent field is left alone; the host
   * writes the value into its `config.toml` and answers with the file re-read,
   * so a caller can never see an optimistic echo.
   */
  async setMarketSettings(patch: MarketSettingsPatch): Promise<MarketSettings> {
    return this.transport.request<MarketSettings>("market/settings-set", patch);
  }

  // --- Store (winget-style unified catalog) --------------------------------

  /** All store items across enabled marketplaces (display + install state). */
  async listStore(): Promise<StoreList> {
    return this.transport.request<StoreList>("store/list", {});
  }

  /**
   * Category dictionary across enabled markets plus the market-level tag
   * vocabulary (doc `43`) — filter-bar material. An empty `items` means no
   * market declares a dictionary, not a failure.
   */
  async listStoreCategories(): Promise<StoreCategories> {
    return this.transport.request<StoreCategories>("store/categories", {});
  }

  /** One-click install: import (when missing) + register in one call. */
  async installStoreEntry(
    marketplaceId: string,
    entryName: string,
  ): Promise<StoreInstallResult> {
    return this.transport.request<StoreInstallResult>("store/install-entry", {
      marketplace_id: marketplaceId,
      entry_name: entryName,
    });
  }

  /**
   * Upgrade an installed entry to the version its marketplace advertises.
   *
   * The host installs the new version before releasing the old one, so a failure
   * leaves the previous installation usable (`released_count: 0` is the machine
   * readable form of that). Refused for an entry that is not installed — this is
   * never a second way to install something.
   */
  async updateStoreEntry(
    marketplaceId: string,
    entryName: string,
  ): Promise<StoreInstallResult> {
    return this.transport.request<StoreInstallResult>("store/update-entry", {
      marketplace_id: marketplaceId,
      entry_name: entryName,
    });
  }
}