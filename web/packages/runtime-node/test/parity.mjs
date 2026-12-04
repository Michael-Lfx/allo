// Parity harness: one identical transcript against the Rust host and the Node
// host, then a per-method diff of kind (result vs error code), top-level key
// sets and capabilities.
//
// Usage: node test/parity.mjs [path-to-rust-exe]
// Default: <repo>/target/release/agent-store.exe

import { spawn } from "node:child_process";
import { promises as fs } from "node:fs";
import { existsSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { createHost } from "../src/host.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "../../../..");
const rustExe = process.argv[2] ?? path.join(repoRoot, "target", "release", "agent-store.exe");

let nextId = 1;
function rpc(socket, method, params) {
  const id = `p${nextId++}`;
  return new Promise((resolve, reject) => {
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
}

async function connect(baseUrl) {
  const socket = new WebSocket(`${baseUrl.replace(/\/$/, "")}/api/app-server/ws`.replace(/^http/, "ws"));
  await new Promise((resolve, reject) => {
    socket.addEventListener("open", resolve);
    socket.addEventListener("error", reject);
  });
  const init = await rpc(socket, "initialize", { protocol_version: "fp-22", client: { name: "parity", version: "1" } });
  await rpc(socket, "initialized", {});
  return { socket, init };
}

async function startRust(dataDir, port) {
  const child = spawn(rustExe, ["--data-dir", dataDir, "--port", String(port), "--no-open"], {
    stdio: ["ignore", "pipe", "pipe"],
  });
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("rust host did not report listening within 40s")), 40_000);
    child.stdout.on("data", (chunk) => {
      if (chunk.toString().includes('"listening"')) {
        clearTimeout(timer);
        resolve();
      }
    });
    child.on("exit", (code) => reject(new Error(`rust host exited (${code})`)));
  });
  return child;
}

const keySet = (value) =>
  value && typeof value === "object" && !Array.isArray(value) ? Object.keys(value).sort() : [];

const workspace = await fs.mkdtemp(path.join(os.tmpdir(), "agent-store-parity-"));

// Fixture in the CodeBuddy plugin-market layout, the one the Rust probe accepts.
const marketDir = path.join(workspace, "market");
const entryDir = path.join(marketDir, "plugins", "team-a");
await fs.mkdir(path.join(entryDir, ".codebuddy-plugin"), { recursive: true });
await fs.mkdir(path.join(entryDir, "agents"), { recursive: true });
await fs.mkdir(path.join(entryDir, "skills", "hello"), { recursive: true });
await fs.mkdir(path.join(marketDir, ".codebuddy-plugin"), { recursive: true });
await fs.writeFile(
  path.join(marketDir, ".codebuddy-plugin", "marketplace.json"),
  JSON.stringify({ name: "parity", plugins: [{ name: "team-a", source: "./plugins/team-a", description: "parity fixture" }] }),
);
await fs.writeFile(
  path.join(entryDir, ".codebuddy-plugin", "plugin.json"),
  JSON.stringify({ name: "team-a", version: "2.0.0", kind: "agent" }),
);
await fs.writeFile(path.join(entryDir, "agents", "lead.md"), "# Lead\nYou lead.\n");
await fs.writeFile(path.join(entryDir, "skills", "hello", "SKILL.md"), "---\nname: hello\ndescription: hi\n---\n");

const nodeHost = await createHost({ dataDir: path.join(workspace, "node"), port: 0 });
if (!existsSync(rustExe)) {
  console.error(`rust host not found at ${rustExe}`);
  await nodeHost.close();
  process.exit(1);
}
const rustChild = await startRust(path.join(workspace, "rust"), 8973);

const node = await connect(nodeHost.url);
const rust = await connect("http://127.0.0.1:8973");

const run = async (target, method, params) => {
  const payload = await rpc(target.socket, method, params);
  return { kind: payload.error ? `error:${payload.error.code}` : "result", body: payload.error ?? payload.result };
};

const rows = [];
async function compare(label, method, params) {
  const a = await run(rust, method, params);
  const b = await run(node, method, params);
  const onlyRust = keySet(a.body).filter((key) => !keySet(b.body).includes(key));
  const onlyNode = keySet(b.body).filter((key) => !keySet(a.body).includes(key));
  rows.push({
    label,
    rust: a.kind,
    node: b.kind,
    shape: onlyRust.length || onlyNode.length ? `${onlyRust.length ? `rust:${onlyRust.join(",")}` : ""}${onlyNode.length ? ` node:${onlyNode.join(",")}` : ""}` : "same",
  });
  return { rust: a, node: b };
}

const added = await compare("market/add", "market/add", { name: "demo", source_kind: "directory", source: marketDir });
await compare("market/list", "market/list", {});
await compare("store/list", "store/list", {});

const rustInstall = await run(rust, "store/install-entry", { marketplace_id: "demo", entry_name: "team-a" });
const nodeInstall = await run(node, "store/install-entry", { marketplace_id: "demo", entry_name: "team-a" });
rows.push({
  label: "store/install-entry",
  rust: rustInstall.kind,
  node: nodeInstall.kind,
  shape: `rust:${keySet(rustInstall.body).join(",")} | node:${keySet(nodeInstall.body).join(",")}`,
});

for (const [label, target, install] of [["rust", rust, rustInstall], ["node", node, nodeInstall]]) {
  const snapshotId = install.body?.snapshot_id;
  if (!snapshotId) continue;
  const resources = await run(target, "store/resources", { snapshot_id: snapshotId });
  rows.push({ label: `${label}: store/resources`, rust: "", node: "", shape: keySet(resources.body).join(",") });
  const agentId = install.body?.resources?.personas?.[0]?.id;
  if (agentId) {
    const pack = await run(target, "agent/export", { agent_id: agentId });
    rows.push({ label: `${label}: agent/export`, rust: "", node: "", shape: keySet(pack.body).join(",") });
  }
}

// Acid test for the digest rule: both hosts imported the same tree, so
// `content_digest` must be identical or a client caching by digest breaks.
{
  const rustDigest = rustInstall.body?.resources?.content_digest;
  const nodeDigest = nodeInstall.body?.resources?.content_digest;
  rows.push({
    label: "content_digest (same tree)",
    rust: rustDigest ?? "(none)",
    node: nodeDigest ?? "(none)",
    shape: rustDigest === nodeDigest ? "identical" : "DIFFERENT",
  });
}

await compare("store/resources (nope)", "store/resources", { snapshot_id: "nope" });
await compare("agent/list", "agent/list", {});
await compare("team/list", "team/list", {});
await compare("skill/list", "skill/list", {});
await compare("connector/list", "connector/list", {});
await compare("run/get", "run/get", { run_id: "x" });

const rustCaps = rust.init.result?.capabilities ?? {};
const nodeCaps = node.init.result?.capabilities ?? {};
const caps = Object.keys({ ...rustCaps, ...nodeCaps })
  .sort()
  .filter((key) => rustCaps[key] !== nodeCaps[key])
  .map((key) => `  ${key}: rust=${rustCaps[key]} node=${nodeCaps[key]}`);

console.log("=== initialize.capabilities 差异 ===");
console.log(caps.length ? caps.join("\n") : "  (none)");

console.log("\n=== 逐方法差异 ===");
for (const row of rows) {
  const kind = row.rust || row.node ? `${row.rust} | ${row.node}` : "";
  console.log(`${row.label.padEnd(24)} ${kind.padEnd(48)} ${row.shape}`);
}

await fs.writeFile(
  path.join(workspace, "parity.json"),
  JSON.stringify({ caps, rows }, null, 2),
);

rust.socket.close();
node.socket.close();
rustChild.kill();
await nodeHost.close();
await fs.rm(workspace, { recursive: true, force: true });
