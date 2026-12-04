#!/usr/bin/env node
// Minimal MCP stdio server for the smoke test: newline-delimited JSON-RPC,
// one tool (`echo`) so the host's proxy has something real to call.

import readline from "node:readline";

const send = (message) => process.stdout.write(`${JSON.stringify(message)}\n`);

const rl = readline.createInterface({ input: process.stdin });
rl.on("line", (line) => {
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    return;
  }
  if (message.id === undefined) return; // notification
  const respond = (result) => send({ jsonrpc: "2.0", id: message.id, result });
  switch (message.method) {
    case "initialize":
      respond({
        protocolVersion: "2024-11-05",
        capabilities: { tools: {} },
        serverInfo: { name: "fake-mcp", version: "0.0.1" },
      });
      break;
    case "tools/list":
      respond({
        tools: [
          {
            name: "echo",
            description: "echo the input back",
            inputSchema: { type: "object", properties: { text: { type: "string" } } },
          },
        ],
      });
      break;
    case "tools/call":
      respond({
        content: [{ type: "text", text: String(message.params?.arguments?.text ?? "") }],
        isError: false,
      });
      break;
    default:
      send({ jsonrpc: "2.0", id: message.id, error: { code: -32601, message: "method not found" } });
  }
});
