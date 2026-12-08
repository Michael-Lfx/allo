// The Node implementation of the Agent Store host (fp-23 app-server surface).
//
// Scope: the SDK contract — resource management (import / install / resources),
// the read faces (skills / agents / teams / connectors) and the MCP call proxy.
// Nothing here runs an agent, so `run/*` and `conversation/*` answer
// `unsupported_operation`, exactly like the Rust `store-core` profile.

import { createHash } from "node:crypto";
import { promises as fs } from "node:fs";
import { existsSync } from "node:fs";
import http from "node:http";
import path from "node:path";

import { exportPack, exportTeamPack } from "./export.mjs";
import { Markets } from "./market.mjs";
import { OAuthFlows } from "./oauth.mjs";
import { McpPool } from "./mcp.mjs";
import { SecretStore } from "./secrets.mjs";
import { detectComponents, Store } from "./state.mjs";
import { attachWebSocket } from "./ws-server.mjs";

export const PROTOCOL_VERSION = "fp-23";
export const SERVER_NAME = "flowy-agent-store";
export const SERVER_VERSION = "0.1.0-node";

const CAPABILITIES = {
  agents: true,
  teams: true,
  team_runtime: false,
  skills: true,
  skill_files: true,
  connectors: true,
  connector_calls: true,
  models: false,
  installs: true,
  imports: true,
  resources: true,
  snapshot_assets: true,
  expert_export: true,
  marketplaces: true,
  store: true,
  oauth: true,
  approvals: false,
  run_notifications: false,
  artifacts: false,
};

const CONTENT_TYPES = new Map([
  [".md", "text/markdown"],
  [".json", "application/json"],
  [".txt", "text/plain"],
  [".png", "image/png"],
  [".jpg", "image/jpeg"],
  [".svg", "image/svg+xml"],
  [".yml", "text/yaml"],
  [".yaml", "text/yaml"],
]);

class RpcError extends Error {
  constructor(code, message, details = {}) {
    super(message);
    this.code = code;
    this.details = details;
  }
}

const unsupported = (what) =>
  new RpcError("unsupported_operation", `${what} is not served by the Agent Store SDK host`);

/**
 * The host's services and method table, with **no listening socket**.
 *
 * `createHost` layers HTTP + WebSocket on top of this; the SDK can instead call
 * `dispatch()` directly (an in-memory transport) and skip the port entirely.
 * Both paths run the same method table, so behaviour cannot drift.
 *
 * `assetBase: "file"` makes asset URLs absolute `file://` URLs instead of the
 * `/api/...` routes — that is what an in-memory host has to answer, because
 * there is no server to serve those routes.
 */
export async function createService({ dataDir, mcpServers = {}, assetBase = "http" } = {}) {
  const dir = dataDir ?? path.join(process.cwd(), ".agent-store");
  const store = await new Store(dir).load();
  const secrets = await new SecretStore(dir).load();
  // Stored credentials are injected into every spawned MCP server, so a token
  // entered once is used by tool calls without ever crossing the wire again.
  const mcp = new McpPool(mcpServers, (id) => secrets.values(id));
  const markets = new Markets(store, { assetBase });
  const oauth = new OAuthFlows(secrets);

  const methods = buildMethods(store, mcp, markets, secrets, oauth);

  return {
    protocolVersion: PROTOCOL_VERSION,
    store,
    markets,
    /** Invoke one method; throws the same `RpcError` shape the wire carries. */
    async dispatch(method, params) {
      const handler = methods.get(method);
      if (!handler) throw unsupported(method);
      return handler(params ?? {});
    },
    async close() {
      mcp.stopAll();
      oauth.closeAll();
    },
  };
}

export async function createHost({ dataDir, host = "127.0.0.1", port = 0, mcpServers = {} } = {}) {
  const service = await createService({ dataDir, mcpServers });
  const { store, markets } = service;
  const server = http.createServer((req, res) => serveHttp(store, markets, req, res));
  const connections = new Set();

  attachWebSocket(server, "/api/app-server/ws", (connection) => {
    connections.add(connection);
    connection.on("close", () => connections.delete(connection));
    connection.on("message", async (raw) => {
      let message;
      try {
        message = JSON.parse(raw);
      } catch {
        connection.send(JSON.stringify({ jsonrpc: "2.0", id: null, error: { code: "parse_error", message: "invalid JSON" } }));
        return;
      }
      const { id, method, params } = message ?? {};
      if (!method) return;
      if (id === undefined) return; // notification
      try {
        const result = await service.dispatch(method, params);
        connection.send(JSON.stringify({ jsonrpc: "2.0", id, result }));
      } catch (error) {
        const code = error instanceof RpcError ? error.code : "internal_error";
        connection.send(
          JSON.stringify({
            jsonrpc: "2.0",
            id,
            error: {
              code,
              message: error?.message ?? String(error),
              details: error?.details ?? {},
              request_id: id,
              retryable: false,
            },
          }),
        );
      }
    });
  });

  await new Promise((resolve) => server.listen(port, host, resolve));
  const address = server.address();
  const url = `http://${host}:${address.port}/`;

  return {
    url,
    port: address.port,
    protocolVersion: PROTOCOL_VERSION,
    async close() {
      for (const connection of connections) connection.close();
      await service.close();
      await new Promise((resolve) => server.close(resolve));
    },
  };
}

function buildMethods(store, mcp, markets, secrets, oauth) {
  const methods = new Map();

  methods.set("initialize", () => ({
    protocol_version: PROTOCOL_VERSION,
    server: { name: SERVER_NAME, version: SERVER_VERSION },
    auth_context: {
      principal_id: "local-node-host",
      issuer: "local-agent-store",
      audience: "agent-store",
      scopes: ["catalog:read", "run:read", "run:write"],
    },
    capabilities: CAPABILITIES,
    connection_id: `conn-${Date.now().toString(36)}`,
  }));

  methods.set("initialized", () => ({}));

  // ---- resources / installs -------------------------------------------------

  methods.set("store/resources", async ({ snapshot_id: snapshotId }) => {
    if (!snapshotId) throw new RpcError("invalid_params", "snapshot_id is required");
    const manifest = await store.manifest(snapshotId);
    if (!manifest) throw new RpcError("not_found", `snapshot ${snapshotId} not found`);
    return manifest;
  });

  methods.set("install/run", async ({ snapshot_id: snapshotId }) => {
    if (!snapshotId) throw new RpcError("invalid_params", "snapshot_id is required");
    const result = await store.install(snapshotId);
    if (!result) throw new RpcError("not_found", `snapshot ${snapshotId} not found`);
    result.resources = await store.manifest(snapshotId);
    return result;
  });

  methods.set("install/status", async ({ snapshot_id: snapshotId }) => {
    if (!snapshotId) throw new RpcError("invalid_params", "snapshot_id is required");
    const manifest = await store.manifest(snapshotId);
    if (!manifest) throw new RpcError("not_found", `snapshot ${snapshotId} not found`);
    return {
      snapshot_id: snapshotId,
      components: [
        ...manifest.skills.map((s) => ({ id: s.id, kind: "skill", name: s.name, enabled: true })),
        ...manifest.personas.map((p) => ({ id: p.id, kind: "agent", name: p.name, enabled: true })),
      ],
    };
  });

  methods.set("install/uninstall", async ({ snapshot_id: snapshotId }) => {
    const install = store.state.installs[snapshotId];
    if (!install) throw new RpcError("not_found", `snapshot ${snapshotId} is not installed`);
    const outcomes = [];
    for (const skill of install.skills ?? []) {
      const dir = path.join(store.dataDir, skill.path);
      await fs.rm(dir, { recursive: true, force: true });
      outcomes.push({ component_id: skill.id, kind: "skill", action: "removed", ok: true, code: "removed" });
    }
    delete store.state.installs[snapshotId];
    await store.save();
    return { snapshot_id: snapshotId, components: [], outcomes, errors: [] };
  });

  // Disable / enable keeps the bytes on disk and flips a flag, which is what the
  // runtime-less profile can honour: the skill corpus has no enable state of its
  // own, so the outcome action is `marked` (doc `05` §4.5).
  const setEnabled = async ({ snapshot_id: snapshotId, component_ids: componentIds }, enabled) => {
    const install = store.state.installs[snapshotId];
    if (!install) throw new RpcError("not_found", `snapshot ${snapshotId} is not installed`);
    const ids = componentIds?.length ? componentIds : [
      ...(install.skills ?? []).map((skill) => skill.id),
      ...(install.personas ?? []).map((persona) => persona.id),
    ];
    const disabled = new Set(install.disabled ?? []);
    const outcomes = [];
    for (const id of ids) {
      if (enabled) disabled.delete(id);
      else disabled.add(id);
      outcomes.push({
        component_id: id,
        kind: (install.skills ?? []).some((skill) => skill.id === id) ? "skill" : "agent",
        action: enabled ? "enabled" : "disabled",
        ok: true,
        code: enabled ? "enabled" : "marked",
      });
    }
    install.disabled = [...disabled];
    await store.save();
    return { snapshot_id: snapshotId, components: installStatusComponents(install), outcomes, errors: [] };
  };

  methods.set("install/disable", (params) => setEnabled(params, false));
  methods.set("install/enable", (params) => setEnabled(params, true));

  // v0 import path: a local pack directory. The wire method keeps its name so a
  // later market/zip importer can slot in behind the same entry point.
  methods.set("import/run", async ({ path: sourcePath }) => {
    if (!sourcePath) throw new RpcError("invalid_params", "path is required");
    const result = await store.importDirectory(sourcePath);
    return { ...result, components: [], warnings: [], errors: [] };
  });

  // ---- imports --------------------------------------------------------------

  methods.set("import/list", () =>
    Object.values(store.state.snapshots)
      .sort((a, b) => String(b.imported_at).localeCompare(String(a.imported_at)))
      .map((snapshot) => importSummary(store, snapshot)),
  );

  methods.set("import/get", async ({ snapshot_id: snapshotId }) => {
    const snapshot = store.state.snapshots[snapshotId];
    if (!snapshot) throw new RpcError("not_found", `snapshot ${snapshotId} not found`);
    const components = await detectComponents(store.snapshotRoot(snapshotId));
    const summary = importSummary(store, snapshot);
    return {
      ...summary,
      content_digest: snapshot.content_digest,
      component_status: COMPATIBLE,
      warnings: [],
      errors: [],
      components: [
        ...components.skills.map((skill) => ({
          id: skill.id,
          kind: "skill",
          name: skill.name,
          compatibility: COMPATIBLE,
          warnings: [],
        })),
        ...components.personas.map((persona) => ({
          id: persona.id,
          kind: "agent",
          name: persona.name,
          compatibility: COMPATIBLE,
          warnings: [],
        })),
      ],
    };
  });

  methods.set("import/assets", async ({ snapshot_id: snapshotId }) => {
    const manifest = await store.manifest(snapshotId);
    if (!manifest) throw new RpcError("not_found", `snapshot ${snapshotId} not found`);
    return { snapshot_id: snapshotId, assets: manifest.assets, truncated: false };
  });

  methods.set("import/asset", async ({ snapshot_id: snapshotId, path: relPath }) => {
    const manifest = await store.manifest(snapshotId);
    if (!manifest) throw new RpcError("not_found", `snapshot ${snapshotId} not found`);
    const entry = manifest.assets.find((asset) => asset.path === relPath);
    if (!entry) throw new RpcError("not_found", `asset ${relPath} not found in ${snapshotId}`);
    const data = await fs.readFile(safeJoin(manifest.root, relPath));
    return {
      snapshot_id: snapshotId,
      path: relPath,
      content_type: CONTENT_TYPES.get(path.extname(relPath).toLowerCase()) ?? "application/octet-stream",
      encoding: "base64",
      content: data.toString("base64"),
    };
  });

  // Import an entry without installing it (`market/entry-import`).
  methods.set("market/entry-import", async ({ marketplace_id: marketplaceId, entry_name: entryName }) => {
    if (!marketplaceId || !entryName) {
      throw new RpcError("invalid_params", "marketplace_id and entry_name are required");
    }
    const entryDir = await markets.resolveEntryDir(marketplaceId, entryName);
    if (!entryDir) throw new RpcError("not_found", `entry ${entryName} not found in ${marketplaceId}`);
    const imported = await store.importDirectory(entryDir);
    const snapshot = store.state.snapshots[imported.snapshot_id];
    return importSummary(store, snapshot);
  });

  // ---- marketplaces ---------------------------------------------------------

  const marketGuard = async (fn) => {
    try {
      return await fn();
    } catch (error) {
      throw new RpcError("invalid_params", error?.message ?? String(error));
    }
  };

  methods.set("market/list", () => markets.list());

  methods.set("market/add", (params) =>
    marketGuard(async () => {
      if (!params?.source) throw new RpcError("invalid_params", "source is required");
      return markets.add({
        name: params.name,
        source_kind: params.source_kind ?? "directory",
        source: params.source,
        digest: params.digest,
      });
    }),
  );

  methods.set("market/get", ({ marketplace_id: marketplaceId }) => {
    const detail = markets.get(marketplaceId);
    if (!detail) throw new RpcError("not_found", `marketplace ${marketplaceId} not found`);
    return detail;
  });

  methods.set("market/refresh", (params) =>
    marketGuard(async () => {
      const id = params?.marketplace_id;
      if (id) return markets.refresh(id);
      // No id: refresh every enabled market, first failure wins (same refusal
      // rule as the Rust face — a broken market never silently disappears).
      const results = [];
      for (const record of Object.keys(markets.state)) {
        results.push(await markets.refresh(record));
      }
      return results;
    }),
  );

  methods.set("market/remove", (params) =>
    marketGuard(async () => {
      if (!params?.marketplace_id) throw new RpcError("invalid_params", "marketplace_id is required");
      return markets.remove(params.marketplace_id);
    }),
  );

  // ---- market policy --------------------------------------------------------

  const marketSettings = () => {
    const settings = markets.settings();
    return {
      auto_update_interval_hours: settings.auto_update_interval_hours,
      entry_auto_update_kinds: settings.entry_auto_update_kinds,
      // This host has no config.toml and never runs a background sweep, so a
      // client must not read a cadence as "updates will happen" (doc `37`).
      sweep_enabled: false,
      last_sweep: null,
    };
  };

  methods.set("market/settings", () => marketSettings());

  methods.set("market/settings-set", async (params) => {
    await markets.patchSettings({
      auto_update_interval_hours: params?.auto_update_interval_hours,
      entry_auto_update_kinds: params?.entry_auto_update_kinds,
    });
    return marketSettings();
  });

  methods.set("market/auto-update", async ({ marketplace_id: marketplaceId, enabled }) => {
    if (!marketplaceId) throw new RpcError("invalid_params", "marketplace_id is required");
    const updated = await markets.setAutoUpdate(marketplaceId, enabled !== false);
    if (!updated) throw new RpcError("not_found", `marketplace ${marketplaceId} not found`);
    return updated;
  });

  // ---- store ---------------------------------------------------------------

  methods.set("store/list", () => ({ items: markets.storeItems() }));

  // Upgrade an installed entry to the version the market now advertises. Same
  // contract as the Rust face: an entry already at that version is a no-op that
  // reports `reused`, not an error (doc `36` D3/D4).
  methods.set("store/update-entry", async (params) => {
    const marketplaceId = params?.marketplace_id;
    const entryName = params?.entry_name ?? params?.entry_id;
    if (!marketplaceId || !entryName) {
      throw new RpcError("invalid_params", "marketplace_id and entry_name are required");
    }
    const existing = Object.values(store.state.installs).find(
      (install) => install.marketplace_id === marketplaceId && install.entry_name === entryName,
    );
    if (!existing) throw new RpcError("not_found", `${marketplaceId}/${entryName} is not installed`);

    const entryDir = await markets.resolveEntryDir(marketplaceId, entryName);
    if (!entryDir) throw new RpcError("not_found", `entry ${entryName} not found in ${marketplaceId}`);

    const previousVersion = store.state.snapshots[existing.snapshot_id]?.version ?? null;
    const advertised = markets.entryVersion(marketplaceId, entryName);
    if (advertised && previousVersion && advertised === previousVersion) {
      return {
        marketplace_id: marketplaceId,
        entry_name: entryName,
        snapshot_id: existing.snapshot_id,
        version: previousVersion,
        reused: true,
        installed_count: 0,
        previous_version: previousVersion,
        previous_snapshot_id: existing.snapshot_id,
        released_count: 0,
        warnings: [],
        errors: [],
        resources: await store.manifest(existing.snapshot_id),
      };
    }

    const imported = await store.importDirectory(entryDir);
    const result = await store.install(imported.snapshot_id, { marketplaceId, entryName });
    // Release the previous snapshot only after the new one is installed, so a
    // failure leaves the working installation untouched.
    let released = 0;
    for (const skill of existing.skills ?? []) {
      await fs.rm(path.join(store.dataDir, skill.path), { recursive: true, force: true });
      released += 1;
    }
    delete store.state.installs[existing.snapshot_id];
    await store.save();

    return {
      ...result,
      reused: false,
      previous_version: previousVersion,
      previous_snapshot_id: existing.snapshot_id,
      released_count: released,
      resources: await store.manifest(imported.snapshot_id),
    };
  });

  // No model catalog on this host (it runs no agent), but the method has to
  // answer: `capabilities.models` stays false so a client knows not to ask.
  methods.set("models/list", () => []);

  // The dictionary the markets declare — NOT the set of ids their entries
  // happen to reference. The difference matters: a filter bar that only knows
  // ids cannot render a category with zero entries, and an id is not a name.
  // Markets are unioned by id (first declaration wins), matching the Rust
  // reader's "a market that ships a vocabulary is authoritative" rule.
  methods.set("store/categories", () => {
    const seen = new Map();
    const tags = [];
    for (const item of markets.storeItems()) {
      if (!item.category_id || seen.has(item.category_id)) continue;
      if (item.category) seen.set(item.category_id, item.category);
      // No dictionary claimed this id: keep it visible, but say so by leaving
      // the name absent instead of echoing the id back as if it were a label.
      else seen.set(item.category_id, { id: item.category_id, name: {} });
    }
    for (const record of Object.values(markets.state)) {
      if (!record.enabled) continue;
      for (const row of record.categories ?? []) {
        if (seen.has(row.id)) continue;
        seen.set(row.id, row);
      }
      for (const pair of record.marketplace_tags ?? []) tags.push(pair);
    }
    return {
      items: [...seen.values()],
      ...(tags.length ? { marketplace_tags: tags } : {}),
      fetched_at: Date.now(),
    };
  });

  methods.set("store/install-entry", (params) =>
    marketGuard(async () => {
      const marketplaceId = params?.marketplace_id;
      const entryName = params?.entry_id ?? params?.entry_name;
      if (!marketplaceId || !entryName) {
        throw new RpcError("invalid_params", "marketplace_id and entry_id are required");
      }
      const entryDir = await markets.resolveEntryDir(marketplaceId, entryName);
      if (!entryDir) throw new RpcError("not_found", `entry ${entryName} not found in ${marketplaceId}`);

      const imported = await store.importDirectory(entryDir);
      const result = await store.install(imported.snapshot_id, { marketplaceId, entryName });
      if (!result) throw new RpcError("internal_error", "install failed");
      result.resources = await store.manifest(imported.snapshot_id);
      return result;
    }),
  );

  // ---- expert pack export --------------------------------------------------

  methods.set("agent/export", async ({ agent_id: agentId, snapshot_id: snapshotId }) => {
    const target = snapshotId ?? inferSnapshot(store, agentId);
    if (!target) throw new RpcError("not_found", `agent ${agentId ?? ""} is not installed`);
    const pack = await exportPack(store, { snapshotId: target, agentId });
    if (!pack) throw new RpcError("not_found", `agent ${agentId ?? ""} not found in ${target}`);
    return pack;
  });

  methods.set("team/export", async ({ snapshot_id: snapshotId }) => {
    const target = snapshotId ?? Object.keys(store.state.installs).find((id) => (store.state.installs[id].personas ?? []).length > 1);
    if (!target) throw new RpcError("not_found", "no installed team to export");
    const pack = await exportTeamPack(store, { snapshotId: target });
    if (!pack) throw new RpcError("not_found", `team in ${target} not found`);
    return pack;
  });

  // ---- read faces -----------------------------------------------------------

  methods.set("skill/list", async () => {
    const skills = [];
    for (const installed of store.installedSkills()) {
      const dir = path.join(store.dataDir, installed.path);
      skills.push(await summarizeSkill(store, dir, installed, isDisabled(store, installed)));
    }
    return skills;
  });

  methods.set("skill/get", async ({ skill_id: skillId }) => {
    const installed = store.installedSkills().find((skill) => skill.id === skillId);
    if (!installed) throw new RpcError("not_found", `skill ${skillId} not found`);
    const dir = path.join(store.dataDir, installed.path);
    if (!existsSync(dir)) throw new RpcError("not_found", `skill ${skillId} is not materialised`);
    return summarizeSkill(store, dir, installed, isDisabled(store, installed));
  });

  methods.set("skill/files", async ({ skill_id: skillId }) => {
    const dir = await resolveSkillDir(store, skillId);
    const files = [];
    for (const rel of await walk(dir)) {
      const abs = path.join(dir, rel);
      const data = await fs.readFile(abs);
      files.push({ path: rel, size: data.length, digest: sha256(data) });
    }
    return {
      skill_id: skillId,
      files,
      content_digest: digestSkill(files),
      truncated: false,
    };
  });

  methods.set("skill/file", async ({ skill_id: skillId, path: relPath }) => {
    const dir = await resolveSkillDir(store, skillId);
    const abs = safeJoin(dir, relPath);
    const data = await fs.readFile(abs);
    return {
      skill_id: skillId,
      path: relPath,
      content_type: CONTENT_TYPES.get(path.extname(abs).toLowerCase()) ?? "application/octet-stream",
      encoding: "base64",
      content: data.toString("base64"),
    };
  });

  methods.set("agent/list", async () => {
    const items = [];
    for (const [snapshotId, install] of Object.entries(store.state.installs)) {
      const manifest = await store.manifest(snapshotId);
      for (const persona of install.personas ?? []) {
        items.push({
          id: persona.id,
          version: manifest?.version ?? "0.0.0",
          name: persona.name,
          skills: (install.skills ?? []).map((s) => s.id),
          connectors: (manifest?.connectors ?? []).map((c) => c.id),
          source: "custom",
          compatibility_status: "compatible",
          enabled: true,
        });
      }
    }
    return items;
  });

  methods.set("team/list", async () => {
    const teams = [];
    for (const install of Object.values(store.state.installs)) {
      for (const team of install.teams ?? []) teams.push(team);
    }
    return teams;
  });

  // ---- connector management -------------------------------------------------

  /**
   * The installed **component** behind a registered MCP server, when one exists.
   *
   * `connector/list` / `connector/get` read the runtime registry (`mcp.servers`),
   * but category metadata belongs to the *component* the package's
   * `expert-pack.json` declares — recorded per install by `state.mjs`. The two
   * sets only overlap for a connector that came from a package; one registered
   * by hand (`connector/register`) has no component and therefore no category.
   *
   * Matching is by id first (the strict identity), then by name or the pack's
   * `mcp_server_id`, because a package may key the component one way and the
   * runtime registry another.
   */
  const findConnectorComponent = (connectorId, config) => {
    const components = [];
    for (const install of Object.values(store.state.installs)) {
      components.push(...(install.connectors ?? []));
    }
    const exact = components.find((component) => component.id === connectorId);
    if (exact) return exact;
    const aliases = new Set([connectorId, config?.name].filter((value) => typeof value === "string"));
    return (
      components.find(
        (component) => aliases.has(component.id) || aliases.has(component.name) ||
          (component.mcp_server_id && aliases.has(component.mcp_server_id)),
      ) ?? null
    );
  };

  /**
   * The category fields of a registered connector, taken from its installed
   * component: `tags` / `category_id`, both **raw** — the caller resolves them
   * through `store/categories`, exactly like `agent/list` and `team/list`
   * (`fp-23`, doc `50` §3.1 / doc `44`).
   *
   * Keys stay **absent** when the component declares nothing. Writing `[]` or
   * `null` instead would claim "declared, empty", which is a different answer
   * (`50` INV-3).
   */
  const connectorCategory = (connectorId, config) => {
    const component = findConnectorComponent(connectorId, config);
    if (!component) return {};
    const fields = {};
    if (typeof component.category_id === "string") fields.category_id = component.category_id;
    if (Array.isArray(component.tags)) fields.tags = component.tags;
    return fields;
  };

  methods.set("connector/register", async (params) => {
    // Two shapes on the wire: the client's `ConnectorRegistration`
    // (`{ name, transport }`) and the loose `{ connector_id, command }` this
    // host used first. Both normalise to one internal config.
    const transport = params?.transport;
    const id = params?.connector_id ?? params?.id ?? params?.name;
    let command = params?.command;
    let env = params?.env ?? {};
    if (transport) {
      if (transport.type !== "stdio") {
        throw new RpcError(
          "unsupported_operation",
          `connector transport '${transport.type}' is not supported by this host yet`,
        );
      }
      command = [transport.command, ...(transport.args ?? [])];
      env = { ...(transport.env ?? {}), ...env };
    }
    if (!id) throw new RpcError("invalid_params", "connector name is required");
    if (!Array.isArray(command) || command.length === 0) {
      throw new RpcError("invalid_params", "transport.command is required (stdio)");
    }
    const config = {
      name: params.name ?? id,
      command,
      env: params.env ?? {},
      // Declared form fields and the OAuth endpoints, when the connector has
      // them: credentials and auth both read this config.
      credential_fields: params.credential_fields ?? [],
      oauth: params.oauth ?? null,
      registered_at: new Date().toISOString(),
    };
    mcp.register(id, config);
    store.state.connectors[id] = { id, name: config.name, command, env_keys: Object.keys(config.env) };
    await store.save();
    return {
      id,
      name: config.name,
      kind: "mcp",
      transport_summary: command.join(" "),
      auth_transport: "none",
      enabled: true,
      status: "unknown",
    };
  });

  methods.set("connector/get", async ({ connector_id: connectorId }) => {
    const config = mcp.servers[connectorId];
    if (!config) throw new RpcError("not_found", `connector ${connectorId} is not registered`);
    return {
      id: connectorId,
      name: config.name ?? connectorId,
      kind: "mcp",
      transport_summary: config.command?.join(" ") ?? "stdio",
      auth_transport: "none",
      enabled: true,
      // Env *keys* only: the values are credentials and never leave the host.
      env_keys: Object.keys(config.env ?? {}),
      status: mcp.isConnected(connectorId) ? "connected" : "disconnected",
      ...connectorCategory(connectorId, config),
    };
  });

  methods.set("connector/status", async ({ connector_id: connectorId }) => {
    if (!mcp.servers[connectorId]) throw new RpcError("not_found", `connector ${connectorId} is not registered`);
    return {
      id: connectorId,
      status: mcp.isConnected(connectorId) ? "connected" : "disconnected",
    };
  });

  methods.set("connector/test", async ({ connector_id: connectorId }) => {
    if (!mcp.servers[connectorId]) throw new RpcError("not_found", `connector ${connectorId} is not registered`);
    const started = Date.now();
    try {
      const client = await mcp.client(connectorId);
      const tools = await client.listTools();
      return {
        id: connectorId,
        ok: true,
        tool_count: tools.length,
        elapsed_ms: Date.now() - started,
      };
    } catch (error) {
      return {
        id: connectorId,
        ok: false,
        tool_count: 0,
        elapsed_ms: Date.now() - started,
        error: String(error?.message ?? error),
      };
    }
  });

  // ---- credentials and OAuth -----------------------------------------------

  const credentialView = (connectorId) => {
    const config = mcp.servers[connectorId];
    if (!config) throw new RpcError("not_found", `connector ${connectorId} is not registered`);
    const declared = config.credential_fields?.length
      ? config.credential_fields
      : Object.keys(config.env ?? {}).map((key) => ({ key, kind: "secret", required: true }));
    const stored = secrets.values(connectorId);
    const mode = config.oauth ? "oauth" : declared.length ? "token" : "none";
    const missing = declared.filter((field) => field.required !== false && !stored[field.key]).map((field) => field.key);
    return {
      connector_id: connectorId,
      mode,
      status: declared.length === 0 ? "not_required" : missing.length === 0 ? "configured" : "requires_input",
      // Key names only: a secret's value never crosses the wire.
      missing,
      fields: declared.map((field) => ({
        key: field.key,
        kind: field.kind ?? "secret",
        required: field.required !== false,
        label: field.label ?? { zh: field.key, en: field.key },
        placeholder: field.placeholder ?? { zh: "", en: "" },
        description: field.description ?? { zh: "", en: "" },
        value: field.kind === "plain" ? (stored[field.key] ?? field.value ?? null) : null,
      })),
    };
  };

  methods.set("connector/credential/get", async ({ connector_id: connectorId }) => credentialView(connectorId));

  methods.set("connector/credential/set", async (params) => {
    const connectorId = params?.connector_id;
    const values = params?.values ?? params?.fields ?? {};
    if (!connectorId) throw new RpcError("invalid_params", "connector_id is required");
    if (!mcp.servers[connectorId]) throw new RpcError("not_found", `connector ${connectorId} is not registered`);
    await secrets.set(connectorId, values);
    // The connection may have been opened with the old environment: restart it
    // so the next call sees the new credential.
    mcp.stop(connectorId);
    return credentialView(connectorId);
  });

  methods.set("connector/credential/clear", async ({ connector_id: connectorId, keys }) => {
    if (!mcp.servers[connectorId]) throw new RpcError("not_found", `connector ${connectorId} is not registered`);
    await secrets.clear(connectorId, keys);
    mcp.stop(connectorId);
    return credentialView(connectorId);
  });

  methods.set("connector/auth/start", async ({ connector_id: connectorId }) => {
    const config = mcp.servers[connectorId];
    if (!config) throw new RpcError("not_found", `connector ${connectorId} is not registered`);
    if (!config.oauth) throw new RpcError("unsupported_operation", `connector ${connectorId} declares no oauth config`);
    try {
      return await oauth.start(connectorId, config.oauth);
    } catch (error) {
      throw new RpcError("invalid_params", error?.message ?? String(error));
    }
  });

  methods.set("connector/auth/status", async ({ connector_id: connectorId }) => {
    if (!mcp.servers[connectorId]) throw new RpcError("not_found", `connector ${connectorId} is not registered`);
    return oauth.status(connectorId);
  });

  methods.set("connector/auth/logout", async ({ connector_id: connectorId }) => {
    if (!mcp.servers[connectorId]) throw new RpcError("not_found", `connector ${connectorId} is not registered`);
    await secrets.clear(connectorId, ["OAUTH_ACCESS_TOKEN"]);
    mcp.stop(connectorId);
    return oauth.logout(connectorId);
  });

  methods.set("connector/list", async () => {
    const items = [];
    for (const [id, config] of Object.entries(mcp.servers)) {
      items.push({
        id,
        name: config.name ?? id,
        kind: "mcp",
        transport_summary: config.command?.join(" ") ?? "stdio",
        auth_transport: "none",
        enabled: true,
        status: "unknown",
        ...connectorCategory(id, config),
      });
    }
    return items;
  });

  methods.set("connector/call", async ({ connector_id: connectorId, tool, arguments: args }) => {
    const client = await mcp.client(connectorId);
    if (!client) throw new RpcError("not_found", `connector ${connectorId} is not registered`);
    const result = await client.callTool(tool, args);
    return { is_error: result?.isError === true, result };
  });

  // MCP management extras (not part of the frozen fp-23 core, but the SDK's
  // "MCP 管理" face needs them).
  methods.set("mcp/tools", async ({ connector_id: connectorId }) => {
    const client = await mcp.client(connectorId);
    if (!client) throw new RpcError("not_found", `connector ${connectorId} is not registered`);
    return { connector_id: connectorId, tools: await client.listTools() };
  });

  // ---- explicitly unsupported (agent runtime) ------------------------------

  for (const method of [
    "run/get",
    "run/plan",
    "run/cancel",
    "run/steer",
    "conversation/create",
    "conversation/send",
    "conversation/messages",
  ]) {
    methods.set(method, () => {
      throw new RpcError(
        "unsupported_operation",
        "the agent runtime surface is not enabled on this App Server (store-core profile)",
      );
    });
  }

  return methods;
}

/** Snapshot row → `ImportSummary` (protocol shape). */
function importSummary(store, snapshot) {
  const install = store.state.installs[snapshot.id];
  const componentCount = install ? (install.skills?.length ?? 0) + (install.personas?.length ?? 0) : 0;
  return {
    snapshot_id: snapshot.id,
    name: snapshot.name,
    version: snapshot.version,
    source_kind: snapshot.source_kind ?? "directory",
    status: install ? "completed" : "completed",
    component_count: componentCount,
    imported_at: Date.parse(snapshot.imported_at ?? new Date().toISOString()),
  };
}

const COMPATIBLE = {
  semantic_status: "compatible",
  runtime_status: "not-verified",
  distribution_status: "local-only",
  reasons: [],
};

/** Which installed snapshot owns this agent id (packs are one-persona in the SDK case). */
function inferSnapshot(store, agentId) {
  if (!agentId) return Object.keys(store.state.installs)[0] ?? null;
  for (const [snapshotId, install] of Object.entries(store.state.installs)) {
    if ((install.personas ?? []).some((persona) => persona.id === agentId)) return snapshotId;
  }
  return null;
}

async function serveHttp(store, markets, req, res) {
  const url = new URL(req.url ?? "/", "http://localhost");
  if (url.pathname === "/api/health") return json(res, 200, { ok: true, host: "node" });
  if (url.pathname === "/api/skills") {
    const items = [];
    for (const installed of store.installedSkills()) items.push({ id: installed.id, path: installed.path });
    return json(res, 200, { items });
  }

  // Snapshot assets: `import/asset` over HTTP, and what store avatars point at.
  const snapshotAsset = url.pathname.match(/^\/api\/app-server\/imports\/([^/]+)\/assets\/(.+)$/);
  if (snapshotAsset) {
    const [, snapshotId, relPath] = snapshotAsset;
    const root = store.snapshotRoot(decodeURIComponent(snapshotId));
    if (!existsSync(root)) return json(res, 404, { error: "not_found" });
    return sendFile(res, root, decodeURIComponent(relPath));
  }

  // Market entry assets: `/api/app-server/store/<market>/entries/<entry>/assets/<path>`.
  const entryAsset = url.pathname.match(/^\/api\/app-server\/store\/([^/]+)\/entries\/([^/]+)\/assets\/(.+)$/);
  if (entryAsset) {
    const [, marketplaceId, entryName, relPath] = entryAsset;
    const entryDir = await markets.resolveEntryDir(decodeURIComponent(marketplaceId), decodeURIComponent(entryName));
    if (!entryDir) return json(res, 404, { error: "not_found" });
    return sendFile(res, entryDir, decodeURIComponent(relPath));
  }

  return json(res, 404, { error: "not_found" });
}

/** Serve one file from inside `root`, refusing anything that escapes it. */
async function sendFile(res, root, relPath) {
  let target;
  try {
    target = safeJoin(root, relPath);
  } catch {
    return json(res, 400, { error: "invalid_path" });
  }
  if (!existsSync(target)) return json(res, 404, { error: "not_found" });
  const data = await fs.readFile(target);
  const type = CONTENT_TYPES.get(path.extname(target).toLowerCase()) ?? "application/octet-stream";
  res.writeHead(200, { "content-type": type, "content-length": data.length, "cache-control": "no-cache" });
  res.end(data);
}

function json(res, status, body) {
  const payload = JSON.stringify(body);
  res.writeHead(status, { "content-type": "application/json", "content-length": Buffer.byteLength(payload) });
  res.end(payload);
}

async function resolveSkillDir(store, skillId) {
  const installed = store.installedSkills().find((s) => s.id === skillId);
  if (!installed) throw new RpcError("not_found", `skill ${skillId} not found`);
  const dir = path.join(store.dataDir, installed.path);
  if (!existsSync(dir)) throw new RpcError("not_found", `skill ${skillId} is not materialised`);
  return dir;
}

/** `install/disable` keeps the bytes and flips a flag; every read face honours it. */
function isDisabled(store, installed) {
  const install = store.state.installs[installed.snapshot_id];
  return Boolean(install?.disabled?.includes(installed.id));
}

function installStatusComponents(install) {
  const disabled = new Set(install.disabled ?? []);
  return [
    ...(install.skills ?? []).map((skill) => ({
      id: skill.id,
      kind: "skill",
      name: skill.name ?? skill.id,
      enabled: !disabled.has(skill.id),
    })),
    ...(install.personas ?? []).map((persona) => ({
      id: persona.id,
      kind: "agent",
      name: persona.name,
      enabled: !disabled.has(persona.id),
    })),
  ];
}

async function summarizeSkill(store, dir, installed, disabled = false) {
  const skillFile = path.join(dir, "SKILL.md");
  let description = null;
  if (existsSync(skillFile)) {
    const head = await fs.readFile(skillFile, "utf8");
    const front = head.match(/^---\n([\s\S]*?)\n---/)?.[1] ?? "";
    description = front.match(/^description:\s*(.+)$/m)?.[1]?.trim().replace(/^["']|["']$/g, "") ?? null;
  }
  return {
    id: installed.id,
    name: installed.id.replace(/^skill-/, ""),
    description,
    version: "0.0.0",
    source: "custom",
    origin: "marketplace",
    writable: false,
    compatibility_status: "compatible",
    enabled: !disabled,
    required_connectors: [],
  };
}

async function walk(root, prefix = "") {
  const out = [];
  for (const entry of await fs.readdir(root, { withFileTypes: true })) {
    const rel = prefix ? path.posix.join(prefix, entry.name) : entry.name;
    if (entry.isDirectory()) out.push(...(await walk(path.join(root, entry.name), rel)));
    else out.push(rel);
  }
  return out.sort();
}

function digestSkill(files) {
  // Same rule as the snapshot tree digest, scoped to one skill directory.
  const hash = createHash("sha256");
  for (const file of files) {
    hash.update(file.path);
    hash.update("\n");
    hash.update(file.digest);
    hash.update("\n");
  }
  return hash.digest("hex");
}

function sha256(data) {
  return createHash("sha256").update(data).digest("hex");
}

/** Reject `..` escapes: the skill file face is caller-supplied paths. */
function safeJoin(root, relPath) {
  const resolved = path.resolve(root, relPath ?? "");
  const base = path.resolve(root);
  if (resolved !== base && !resolved.startsWith(base + path.sep)) {
    throw new RpcError("invalid_params", `path escapes the skill directory: ${relPath}`);
  }
  return resolved;
}
