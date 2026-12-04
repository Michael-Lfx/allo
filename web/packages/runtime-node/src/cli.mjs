#!/usr/bin/env node
// Standalone entry point, argv-compatible with the Rust host so the SDK can
// point at either binary without changing its spawn contract.
//
//   flowy-agent-store-node --host 127.0.0.1 --port 8787 --data-dir <dir> --no-open

import { existsSync, readFileSync } from "node:fs";

import { createHost } from "./host.mjs";

const args = process.argv.slice(2);
const option = (name, fallback) => {
  const index = args.indexOf(`--${name}`);
  return index >= 0 && args[index + 1] ? args[index + 1] : fallback;
};

const host = option("host", "127.0.0.1");
const port = Number(option("port", "8787"));
const dataDir = option("data-dir", ".agent-store");
const mcpFile = option("mcp-servers", null);

let mcpServers = {};
if (mcpFile && existsSync(mcpFile)) {
  mcpServers = JSON.parse(readFileSync(mcpFile, "utf8"));
}

const instance = await createHost({ dataDir, host, port, mcpServers });

console.log(
  JSON.stringify({
    agent_store: "listening",
    runtime: "node",
    auth: "disabled-local",
    host,
    port: instance.port,
    protocol_version: instance.protocolVersion,
    url: instance.url,
  }),
);

const shutdown = async () => {
  await instance.close();
  process.exit(0);
};
process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);
