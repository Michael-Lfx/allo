// The Node implementation of the Agent Store host (fp-22 app-server surface).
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
import { McpPool } from "./mcp.mjs";
import { detectComponents, Store } from "./state.mjs";
import { attachWebSocket } from "./ws-server.mjs";

export const PROTOCOL_VERSION = "fp-22";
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
  oauth: false,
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

export async function createHost({ dataDir, host = "127.0.0.1", port = 0, mcpServers = {} } = {}) {
  const store = await new Store(dataDir ?? path.join(process.cwd(), ".agent-store")).load();
  const mcp = new McpPool(mcpServers);
  const markets = new Markets(store);

  const methods = buildMethods(store, mcp, markets);
  const server = http.createServer((req, res) => serveHttp(store, req, res));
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
        const handler = methods.get(method);
        if (!handler) throw unsupported(method);
        const result = await handler(params ?? {});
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
      mcp.stopAll();
      await new Promise((resolve) => server.close(resolve));
    },
  };
}

function buildMethods(store, mcp, markets) {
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

  // ---- store ---------------------------------------------------------------

  methods.set("store/list", () => ({ items: markets.storeItems() }));

  methods.set("store/categories", () => {
    const seen = new Map();
    for (const item of markets.storeItems()) {
      if (!item.category_id) continue;
      seen.set(item.category_id, { id: item.category_id, name: { zh: item.category_id, en: item.category_id } });
    }
    return { items: [...seen.values()], fetched_at: Date.now() };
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
      skills.push(await summarizeSkill(store, dir, installed));
    }
    return skills;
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

  // MCP management extras (not part of the frozen fp-22 core, but the SDK's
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

async function serveHttp(store, req, res) {
  const url = new URL(req.url ?? "/", "http://localhost");
  if (url.pathname === "/api/health") return json(res, 200, { ok: true, host: "node" });
  if (url.pathname === "/api/skills") {
    const items = [];
    for (const installed of store.installedSkills()) items.push({ id: installed.id, path: installed.path });
    return json(res, 200, { items });
  }
  return json(res, 404, { error: "not_found" });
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

async function summarizeSkill(store, dir, installed) {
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
    enabled: true,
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
