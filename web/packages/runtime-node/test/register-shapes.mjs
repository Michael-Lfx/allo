// `connector/register` accepts both wire shapes: the client's
// `ConnectorRegistration` (`{ name, transport: { type: "stdio", command, args } }`)
// and the loose `{ connector_id, command: [...] }` the host shipped first.
// A non-stdio transport must be refused explicitly rather than half-registered.

import { promises as fs } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { createHost } from "../src/host.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
let nextId = 1;

const rpc = (socket, method, params) =>
  new Promise((resolve, reject) => {
    const id = `r${nextId++}`;
    const timer = setTimeout(() => reject(new Error(`${method}: timeout`)), 30_000);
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

const check = (label, condition, detail) => {
  if (!condition) {
    console.error(`FAIL ${label}${detail ? `: ${detail}` : ""}`);
    process.exitCode = 1;
  } else {
    console.log(`ok   ${label}`);
  }
};

const dataDir = await fs.mkdtemp(path.join(os.tmpdir(), "agent-store-register-"));
const host = await createHost({ dataDir, port: 0 });
const socket = new WebSocket(`${host.url.replace("http", "ws")}api/app-server/ws`);
await new Promise((resolve, reject) => {
  socket.addEventListener("open", resolve);
  socket.addEventListener("error", reject);
});
await rpc(socket, "initialize", { protocol_version: "fp-22", client: { name: "register-smoke", version: "1" } });
await rpc(socket, "initialized", {});

const probe = [process.execPath, path.join(here, "fake-mcp-server.mjs")];

// Client shape (what `@flowy-agent-store/client` actually sends).
const viaClient = await rpc(socket, "connector/register", {
  name: "client-shape",
  transport: { type: "stdio", command: probe[0], args: probe.slice(1) },
});
check("ConnectorRegistration shape registers", viaClient.result?.id === "client-shape", JSON.stringify(viaClient.error));

const called = await rpc(socket, "connector/call", {
  connector_id: "client-shape",
  tool: "echo",
  arguments: { text: "ok" },
});
check("client-shape connector is callable", called.result?.result?.content?.[0]?.text === "ok", JSON.stringify(called.error));

// Legacy shape.
const legacy = await rpc(socket, "connector/register", { connector_id: "legacy-shape", command: probe });
check("legacy shape still registers", legacy.result?.id === "legacy-shape", JSON.stringify(legacy.error));

// Non-stdio transport is refused, not silently stored.
const httpTransport = await rpc(socket, "connector/register", {
  name: "http-shape",
  transport: { type: "http", url: "https://example.invalid/mcp" },
});
check(
  "http transport is unsupported_operation",
  httpTransport.error?.code === "unsupported_operation",
  JSON.stringify(httpTransport.error),
);

// Missing command is invalid, with the field named.
const missing = await rpc(socket, "connector/register", { name: "no-command" });
check("missing command is invalid_params", missing.error?.code === "invalid_params", JSON.stringify(missing.error));

socket.close();
await host.close();
await fs.rm(dataDir, { recursive: true, force: true });
console.log(process.exitCode ? "\nREGISTER SMOKE FAILED" : "\nREGISTER SMOKE PASSED");
