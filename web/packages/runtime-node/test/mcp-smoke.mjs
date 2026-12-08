// Proves the MCP half of the host: connector/list → mcp/tools → connector/call
// against a real stdio MCP server process.

import { promises as fs } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { createHost } from "../src/host.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
let nextId = 1;

function rpc(socket, method, params) {
  const id = `m${nextId++}`;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`${method}: timeout`)), 15_000);
    const onMessage = (event) => {
      let payload;
      try {
        payload = JSON.parse(event.data);
      } catch {
        return;
      }
      if (payload.id !== id) return;
      clearTimeout(timer);
      socket.removeEventListener("message", onMessage);
      resolve(payload);
    };
    socket.addEventListener("message", onMessage);
    socket.send(JSON.stringify({ jsonrpc: "2.0", id, method, params: params ?? {} }));
  });
}

const check = (label, condition, detail) => {
  if (!condition) {
    console.error(`FAIL ${label}${detail ? `: ${detail}` : ""}`);
    process.exitCode = 1;
  } else {
    console.log(`ok   ${label}`);
  }
};

const dataDir = await fs.mkdtemp(path.join(os.tmpdir(), "agent-store-mcp-"));
const host = await createHost({
  dataDir,
  port: 0,
  mcpServers: {
    fake: { command: [process.execPath, path.join(here, "fake-mcp-server.mjs")] },
  },
});

const socket = new WebSocket(`${host.url.replace("http", "ws")}api/app-server/ws`);
await new Promise((resolve, reject) => {
  socket.addEventListener("open", resolve);
  socket.addEventListener("error", reject);
});

await rpc(socket, "initialize", { protocol_version: "fp-23", client: { name: "mcp-smoke", version: "1" } });
await rpc(socket, "initialized", {});

const connectors = await rpc(socket, "connector/list", {});
const connectorList = Array.isArray(connectors.result) ? connectors.result : connectors.result?.items ?? [];
check("connector/list exposes the server", connectorList.some((c) => c.id === "fake"), JSON.stringify(connectors.error));

const tools = await rpc(socket, "mcp/tools", { connector_id: "fake" });
check("mcp/tools lists echo", tools.result?.tools?.some((t) => t.name === "echo"), JSON.stringify(tools.error));

const call = await rpc(socket, "connector/call", {
  connector_id: "fake",
  tool: "echo",
  arguments: { text: "hello mcp" },
});
check("connector/call proxies the tool", call.result?.result?.content?.[0]?.text === "hello mcp", JSON.stringify(call.error));
check("connector/call is_error false", call.result?.is_error === false);

const unknown = await rpc(socket, "connector/call", { connector_id: "nope", tool: "echo", arguments: {} });
check("unknown connector is not_found", unknown.error?.code === "not_found", JSON.stringify(unknown.error));

socket.close();
await host.close();
await fs.rm(dataDir, { recursive: true, force: true });
console.log(process.exitCode ? "\nMCP SMOKE FAILED" : "\nMCP SMOKE PASSED");
