// MCP stdio client.
//
// The spec frames messages as newline-delimited JSON on the child's stdio, so a
// client is a spawn + a readline + a pending-request map. No SDK dependency:
// the only surface the store host needs is initialize / tools/list / tools/call,
// and every failure has to surface as a protocol error the caller can branch on.

import { spawn } from "node:child_process";
import readline from "node:readline";

const PROTOCOL_VERSION = "2024-11-05";

export class McpClient {
  constructor(config, { requestTimeoutMs = 30_000 } = {}) {
    this.config = config;
    this.requestTimeoutMs = requestTimeoutMs;
    this.nextId = 1;
    this.pending = new Map();
    this.child = null;
    this.tools = null;
  }

  async start() {
    if (this.child) return this;
    const [command, ...args] = this.config.command;
    if (!command) throw new Error("mcp server config has no command");
    // Only `.cmd`/`.bat` launchers need a shell (how npm-installed MCP servers
    // arrive on Windows); a plain executable must be spawned directly, because
    // `shell: true` concatenates arguments instead of escaping them.
    const needsShell = process.platform === "win32" && /\.(cmd|bat)$/i.test(command);
    this.child = spawn(command, args, {
      stdio: ["pipe", "pipe", "pipe"],
      env: { ...process.env, ...(this.config.env ?? {}) },
      shell: needsShell,
    });
    this.child.on("exit", (code) => {
      for (const [, entry] of this.pending) entry.reject(new Error(`mcp server exited (${code})`));
      this.pending.clear();
      this.child = null;
    });
    const rl = readline.createInterface({ input: this.child.stdout });
    rl.on("line", (line) => this._onLine(line));

    await this.request("initialize", {
      protocolVersion: PROTOCOL_VERSION,
      capabilities: {},
      clientInfo: { name: "flowy-agent-store-node", version: "0.1.0" },
    });
    this.notify("notifications/initialized", {});
    return this;
  }

  _onLine(line) {
    const text = line.trim();
    if (!text) return;
    let message;
    try {
      message = JSON.parse(text);
    } catch {
      return;
    }
    if (message.id === undefined) return; // notification / server request we ignore
    const entry = this.pending.get(message.id);
    if (!entry) return;
    this.pending.delete(message.id);
    clearTimeout(entry.timer);
    if (message.error) entry.reject(new Error(message.error.message ?? JSON.stringify(message.error)));
    else entry.resolve(message.result);
  }

  request(method, params) {
    if (!this.child) return Promise.reject(new Error("mcp server is not running"));
    const id = this.nextId++;
    const payload = JSON.stringify({ jsonrpc: "2.0", id, method, params: params ?? {} });
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`${method}: timed out after ${this.requestTimeoutMs}ms`));
      }, this.requestTimeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      this.child.stdin.write(`${payload}\n`);
    });
  }

  notify(method, params) {
    if (!this.child) return;
    this.child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", method, params: params ?? {} })}\n`);
  }

  async listTools() {
    if (this.tools) return this.tools;
    const result = await this.request("tools/list", {});
    this.tools = result?.tools ?? [];
    return this.tools;
  }

  async callTool(name, args) {
    return this.request("tools/call", { name, arguments: args ?? {} });
  }

  stop() {
    if (!this.child) return;
    try {
      this.child.stdin.end();
      this.child.kill();
    } catch {
      // already gone
    }
    this.child = null;
  }
}

/** Start (and memoise) one client per server key. */
export class McpPool {
  constructor(servers, secretResolver = () => ({})) {
    this.servers = servers ?? {};
    this.clients = new Map();
    this.secretResolver = secretResolver;
  }

  async client(serverId) {
    const config = this.servers[serverId];
    if (!config) return null;
    if (this.clients.has(serverId)) return this.clients.get(serverId);
    const client = new McpClient({
      ...config,
      // Stored credentials are merged last so a saved token wins over a stale
      // inline env value.
      env: { ...(config.env ?? {}), ...this.secretResolver(serverId) },
    });
    await client.start();
    this.clients.set(serverId, client);
    return client;
  }

  /** Register (or replace) a server at runtime; drops any cached connection. */
  register(serverId, config) {
    this.stop(serverId);
    this.servers[serverId] = config;
  }

  remove(serverId) {
    this.stop(serverId);
    delete this.servers[serverId];
  }

  stop(serverId) {
    const client = this.clients.get(serverId);
    if (client) {
      client.stop();
      this.clients.delete(serverId);
    }
  }

  isConnected(serverId) {
    return this.clients.has(serverId);
  }

  stopAll() {
    for (const client of this.clients.values()) client.stop();
    this.clients.clear();
  }
}
