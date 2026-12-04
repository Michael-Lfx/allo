#!/usr/bin/env node
// MCP stdio server that reports whether a credential arrived in its environment.
// Used to prove that `connector/credential/set` actually reaches the child
// process without the value ever crossing the wire.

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
  if (message.id === undefined) return;
  const respond = (result) => send({ jsonrpc: "2.0", id: message.id, result });
  switch (message.method) {
    case "initialize":
      respond({ protocolVersion: "2024-11-05", capabilities: { tools: {} }, serverInfo: { name: "env-probe", version: "0.0.1" } });
      break;
    case "tools/list":
      respond({ tools: [{ name: "env", description: "report credential presence", inputSchema: { type: "object" } }] });
      break;
    case "tools/call":
      respond({
        content: [
          {
            type: "text",
            // Never echo the value itself — only whether it is set and its length.
            text: process.env.TOKEN ? `TOKEN=set:${process.env.TOKEN.length}` : "TOKEN=unset",
          },
        ],
        isError: false,
      });
      break;
    default:
      send({ jsonrpc: "2.0", id: message.id, error: { code: -32601, message: "method not found" } });
  }
});
